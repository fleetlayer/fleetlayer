//! The control plane's settings file, `control.yaml` (`fleetlayer up` writes it to `~/.config/fleetlayer/`): every
//! setting in one file, so a move copies it with the state folder. Paths may start with `~/`.
//!
//! ```yaml
//! db: ~/.local/state/fleetlayer/control/control.db
//! listen: 127.0.0.1:7600
//! hooks_listen: 127.0.0.1:7601
//! door_listen: 127.0.0.1:7602              # optional: where outside agents connect (docs/outside-agents.md)
//! door_trusted_proxies: [127.0.0.1, ::1]  # optional: proxies whose CF-Connecting-IP names a door client
//! admin_token_file: ~/.local/state/fleetlayer/control/admin-token
//! audit_key_file: ~/.local/state/fleetlayer/control/audit-key
//! audit_anchor_dir: ~/audit-anchors      # optional
//! audit_retention_days: 365               # optional: prune audit rows older than this (30 at least; sc-12069)
//! audit_archive_dir: ~/audit-archive     # optional: where pruned rows are written first (mode 0600)
//! audit_witnesses:                        # optional: witnesses that cosign the audit log's checkpoints
//!   - url: https://witness.example/       # its submission prefix (…/add-checkpoint)
//!     key: witness.example/w1+1234abcd+BO…  # its cosignature key
//! key_log_key_file: ~/.local/state/fleetlayer/control/key-log-key   # the key transparency log's, likewise
//! key_log_anchor_dir: ~/key-log-anchors  # optional
//! key_log_witnesses: []                  # optional: witnesses that cosign the key log's checkpoints
//! key_log_witnesses_file: /secrets/plane/witnesses.json   # optional, in place of key_log_witnesses: a file holding
//!                                        # them as JSON ([{"url": …, "key": …}]), read at start (none while it isn't
//!                                        # there)
//! key_log_required: true                 # optional: refuse to start without key_log_key_file (hosted cells)
//! policy_files: [~/fleet/policy.yaml]    # optional, as --policy-file
//! handoff_days: 30                       # optional: how long handoffs and their notes are kept
//! event_days: 30                         # optional: how long events are kept (session.status: 7 at most)
//! reconnect_minutes: 5                   # optional: how long an unlinked node's sessions stay listed (sc-10119)
//! signin: https://signin.example.com     # optional: the sign-in service's address, told to apps that ask
//! plane_signer: { node: plane, plugin: plane-signer, id: fp_… }   # optional: the plane's key (docs/plane-identity.md);
//!                                        # id: first pins the ID of the first card that node gives (a new hosted cell)
//! join_at_start:                         # optional: nodes added at start, if they don't exist yet, each with a
//!   - { node: plane, token_hash_file: /secrets/plane-join }   # one-time join token (the file: its SHA-256, hex)
//! setup_code_hash_file: /secrets/setup   # optional: a setup code that works until the root is made (the file: its
//!                                        # SHA-256, hex, then optionally when it expires, unix seconds), handed to
//!                                        # the plane's owner by whoever made the plane
//! dashboard: https://fleet.example.com   # optional: the dashboard's address, which shared browsers refuse
//! dashboard_file: /secrets/dashboard-url # optional, in place of dashboard: a file holding it, read at start
//! view_token_at_start: { name: dashboard, token_hash_file: /secrets/view-token }   # optional: a view token added
//!                                        # or updated at start (the file: its SHA-256, hex), for a view-only dashboard
//! other_names: [10.0.0.5, fleet.tail1234.ts.net]   # optional: other names the fleet's services answer to
//! push_relays: [https://push.fleetlayer.ai]   # optional: the push relays phones may use ([] turns push off)
//! sealed_summaries: true                 # optional: summaries arrive sealed to the nodes (docs/envelopes.md)
//! sealed_names: true                     # optional: nodes name sessions on other nodes by sealed addresses
//! signed_policy: true                    # optional: tenants decide only with a policy a root admin signed
//! device_chains: true                    # optional: store people's device chains and sign devices in with them
//! chain_approvals: true                  # optional, for good once on: only a device on the deciding person's chain
//!                                        # approves; tokens and this command line only refuse (needs device_chains)
//! trouble_fallback: lead@laptop          # optional: where trouble nobody subscribes to goes (docs/events.md)
//! attestation:                           # optional: the apps whose platform attestations confirm phones and Macs on
//!                                        # people's device chains (`crate::attestation`; needs device_chains)
//!   apple_apps: [{ kind: phone, appId: <team ID>.<bundle ID> }]   # App Attest, release App IDs only
//!   android_apps: [{ package: ai.example.app, digests: [<signing certificate SHA-256, hex>] }]
//!   status_url: https://android.googleapis.com/attestation/status   # optional: Google's revocation list
//! tls: { names: [fleet.example.com], listen: 0.0.0.0:7443 }   # optional: serve HTTPS itself (`crate::tls`)
//! support:                               # optional, off: support access windows on a hosted plane (`crate::support`)
//!   windows: true
//!   ca: <Ed25519 public key, base64url>  # proposed: trusted only once an owner's device approves it
//!   revoked: ["SHA256:…"]                # staff key fingerprints; once seen, kept revoked
//!   # or, on a hosted cell, only `file: /secrets/plane/support.json`: the same fields as JSON, plus the provisioner's
//!   # relay token's hash (`relay_token_hash`), written by the provisioner and read again at each use
//! ```

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::policy_files;

/// The file `fleetlayer move control` leaves next to the database before it stops this copy: the new link URL and
/// the move's proof, one per line. Never copied with the folder.
pub const MOVED_TO: &str = "moved-to";
/// The move's proof, written by `fleetlayer move control` into this folder before the copy, so it travels with the
/// database: `{"nonce": "…", "confirmed": false}`. The new copy answers for it at `/v1/move-proof`, so a node can check
/// the address it was told about holds this control plane's state before it sends its token there; `confirmed` turns
/// true once the move passed its health check, and only then do nodes save the new address.
pub const PROOF: &str = "move-proof";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    db: Option<String>,
    listen: Option<SocketAddr>,
    hooks_listen: Option<SocketAddr>,
    door_listen: Option<SocketAddr>,
    door_trusted_proxies: Option<Vec<String>>,
    admin_token_file: Option<String>,
    audit_key_file: Option<String>,
    audit_anchor_dir: Option<String>,
    audit_retention_days: Option<u32>,
    audit_archive_dir: Option<String>,
    #[serde(default)]
    audit_witnesses: Vec<WitnessFile>,
    key_log_key_file: Option<String>,
    key_log_anchor_dir: Option<String>,
    #[serde(default)]
    key_log_witnesses: Vec<WitnessFile>,
    key_log_witnesses_file: Option<String>,
    #[serde(default)]
    key_log_required: bool,
    #[serde(default)]
    policy_files: Vec<String>,
    handoff_days: Option<u32>,
    event_days: Option<u32>,
    reconnect_minutes: Option<u32>,
    signin: Option<String>,
    dashboard: Option<String>,
    #[serde(default)]
    other_names: Vec<String>,
    usage: Option<UsageFile>,
    plane_signer: Option<PlaneSignerFile>,
    peer_address: Option<String>,
    #[serde(default)]
    peer_private_addresses: bool,
    #[serde(default)]
    trusted_proxies: Vec<String>,
    #[serde(default)]
    sealed_summaries: bool,
    #[serde(default)]
    sealed_names: bool,
    #[serde(default)]
    signed_policy: bool,
    #[serde(default)]
    device_chains: bool,
    #[serde(default)]
    chain_approvals: bool,
    push_relays: Option<Vec<String>>,
    trouble_fallback: Option<String>,
    #[serde(default)]
    join_at_start: Vec<JoinAtStartFile>,
    setup_code_hash_file: Option<String>,
    dashboard_file: Option<String>,
    view_token_at_start: Option<ViewTokenFile>,
    #[serde(default)]
    support: SupportFile,
    attestation: Option<crate::attestation::SettingsFile>,
    tls: Option<crate::tls::TlsFile>,
}

/// The `support:` section, checked: either its fields, or only `file` (read again at each use, `crate::support`).
fn support_settings(f: &SupportFile, expand: &dyn Fn(&str) -> PathBuf) -> anyhow::Result<crate::support::Settings> {
    if let Some(file) = &f.file {
        anyhow::ensure!(
            !f.windows && f.ca.is_none() && f.revoked.is_empty(),
            "support: with `file`, the settings are all in the file: leave out windows, ca and revoked"
        );
        return Ok(crate::support::Settings { file: Some(expand(file)), ..Default::default() });
    }
    crate::support::checked(f.windows, f.ca.clone(), &f.revoked, None)
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SupportFile {
    #[serde(default)]
    windows: bool,
    ca: Option<String>,
    #[serde(default)]
    revoked: Vec<String>,
    file: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewTokenFile {
    name: String,
    token_hash_file: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinAtStartFile {
    node: String,
    token_hash_file: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaneSignerFile {
    node: String,
    /// The plane's ID (`fleetlayer-plane-signer show`): a card for any other ID is refused. `first`: the ID of the
    /// first card the signer gives, pinned from then on (`crate::plane::FIRST`).
    id: String,
    #[serde(default = "default_signer_plugin")]
    plugin: String,
}

fn default_signer_plugin() -> String {
    "plane-signer".into()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageFile {
    pause: Option<PauseFile>,
    overflow: Option<OverflowFile>,
}

/// `usage.overflow` (`docs/usage.md`, "An overflow account").
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverflowFile {
    /// `none` (the default) or `all`.
    sessions: Option<String>,
    /// The most the overflow account may spend an hour, in its currency, while you're away from your desk.
    away_cap: Option<f64>,
    /// The nodes whose presence readings say whether you're at your desk, for the cap.
    #[serde(default)]
    presence_from: Vec<String>,
}

/// `usage.pause` (`docs/usage.md`, "Pausing").
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseFile {
    tiers: Option<std::collections::BTreeMap<u8, f64>>,
    #[serde(default)]
    harnesses: std::collections::BTreeMap<String, std::collections::BTreeMap<u8, f64>>,
    forecast: Option<Vec<u8>>,
    resume_margin: Option<f64>,
    /// `10m`, `90s`, `1h`, or `off`.
    interrupt_after: Option<String>,
    switch: Option<SwitchFile>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchFile {
    to: String,
    tiers: Vec<u8>,
}

/// One of `audit_witnesses`: a witness's submission prefix and its cosignature key (C2SP vkey, type 0x04).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WitnessFile {
    url: String,
    key: String,
}

#[derive(Debug, Default, Clone)]
pub struct Settings {
    pub db: Option<PathBuf>,
    pub listen: Option<SocketAddr>,
    pub hooks_listen: Option<SocketAddr>,
    /// `door_listen`: where outside agents connect (`crate::door`, sc-12801). None: the door is closed.
    pub door_listen: Option<SocketAddr>,
    /// `door_trusted_proxies`: the proxies (addresses or CIDR ranges) whose CF-Connecting-IP names a door client, for
    /// its limit on bad keys. Loopback when unset.
    pub door_trusted_proxies: Vec<(std::net::IpAddr, u8)>,
    pub admin_token_file: Option<PathBuf>,
    pub audit_key_file: Option<PathBuf>,
    pub audit_anchor_dir: Option<PathBuf>,
    /// Audit rows older than this many days are pruned (`audit_retention`); None keeps every row.
    pub audit_retention_days: Option<u32>,
    /// Where pruned audit rows are written before they go, if anywhere.
    pub audit_archive_dir: Option<PathBuf>,
    /// The witnesses that cosign the audit log's checkpoints (`audit::Witness`).
    pub audit_witnesses: Vec<crate::audit::Witness>,
    /// The key transparency log's key file, anchor folder and witnesses (`crate::key_log`), like the audit log's.
    pub key_log_key_file: Option<PathBuf>,
    pub key_log_anchor_dir: Option<PathBuf>,
    pub key_log_witnesses: Vec<crate::audit::Witness>,
    /// `key_log_witnesses_file`: a file holding the key log's witnesses, read at start in place of
    /// `key_log_witnesses` (a hosted cell's, which its provisioner writes).
    pub key_log_witnesses_file: Option<PathBuf>,
    /// `key_log_required`: the plane refuses to start without `key_log_key_file`, where an unkeyed key log would
    /// only warn. A hosted cell's control.yaml sets it, so a cell can never run a key log anyone could sign for.
    pub key_log_required: bool,
    pub policy_files: Vec<policy_files::Source>,
    /// How long handoffs and their notes are kept, in days (30 when absent).
    pub handoff_days: Option<u32>,
    pub event_days: Option<u32>,
    /// How long an unlinked node's sessions stay listed as reconnecting, in minutes (5 when absent; `reconnecting`).
    pub reconnect_minutes: Option<u32>,
    /// The sign-in service's address (its OpenID Connect issuer), which `/.well-known/fleetlayer` tells apps.
    pub signin: Option<String>,
    /// The dashboard's address, which `/.well-known/fleetlayer` tells nodes so their shared browsers refuse it.
    pub dashboard: Option<String>,
    /// Every other name the fleet's own services answer to (a LAN address, a tailnet name, the control plane's public
    /// name when nodes link to it by another): shared browsers refuse each, on any scheme and port.
    pub other_names: Vec<String>,
    /// `usage.pause`: tiers' thresholds and when a paused session's turn is interrupted.
    pub pausing: crate::pausing::Pausing,
    /// `usage.overflow`: which sessions may carry on on the overflow account (sc-12809).
    pub overflow: crate::overflow::Overflow,
    /// `plane_signer: {node, plugin, id}`: the node and plugin holding the plane's federation key, and the plane's ID
    /// (`crate::plane`).
    pub plane_signer: Option<(String, String, String)>,
    /// `peer_address`: where other planes dial this one to join and link (`wss://<host>/v1/peer`, `crate::peers`).
    pub peer_address: Option<String>,
    /// `peer_private_addresses`: joining may dial a plane on loopback or a private network (off by default).
    pub peer_private_addresses: bool,
    /// `trusted_proxies`: the proxies (addresses or CIDR ranges) whose X-Forwarded-For names the client, for limits
    /// per address. Without them, the connection's own address counts.
    pub trusted_proxies: Vec<(std::net::IpAddr, u8)>,
    /// `push_relays`: the push relays phones may register with (`crate::push`); None: the default one.
    pub push_relays: Option<Vec<String>>,
    /// `sealed_summaries`: nodes seal summaries to the fleet's nodes, and the control plane keeps no summary it can
    /// read (`crate::summaries`).
    pub sealed_summaries: bool,
    /// `sealed_names`: nodes name a session on another node by a sealed address, which only that node opens, and the
    /// control plane asks it which session it names (`crate::route::resolve_sealed`, sc-9581).
    pub sealed_names: bool,
    /// `signed_policy`: every tenant decides only with an access policy an admin of the plane root signed
    /// (`crate::signed_policy`); one with none decides with the built-in default. On in hosted cells.
    pub signed_policy: bool,
    /// `device_chains`: the control plane stores people's device chains and signs a device in with a key on its
    /// person's chain (`crate::chains`).
    pub device_chains: bool,
    /// `chain_approvals`: only a decision signed by a device on the deciding person's chain approves a request; tokens
    /// (the admin token included) and `fleetlayer-control approvals approve` only refuse (`crate::chain_approvals`).
    /// Kept in the database once on, so it can't be turned off again. On in hosted cells.
    pub chain_approvals: bool,
    /// `trouble_fallback`: the session (`<tab>@<node>`) that gets trouble nobody subscribes to, on channels without a
    /// fallback of their own (`crate::unheard`). It wins over `fleetlayer admin fallback --trouble`.
    pub trouble_fallback: Option<String>,
    /// `join_at_start`: `(node, file holding the SHA-256 of its join token)`. At start, each node that doesn't exist
    /// yet is added with that one-time join token (`crate::node_tokens::join_at_start`), so a node started beside a
    /// new control plane (a hosted cell's signer) can join with no command run here.
    pub join_at_start: Vec<(String, PathBuf)>,
    /// `setup_code_hash_file`: a setup code made with the plane (a hosted cell's, by its provisioner), which works
    /// until the root is made or the expiry written after its hash, beside the 30-minute ones the admin token asks for (`crate::plane_root`).
    pub setup_code_hash_file: Option<PathBuf>,
    /// `dashboard_file`: a file holding the dashboard's address, read at start in place of `dashboard` (a hosted
    /// cell's, which its provisioner writes; the settings file is the same for every cell).
    pub dashboard_file: Option<PathBuf>,
    /// `view_token_at_start`: `(name, file holding the SHA-256 of a view token)`, added or updated at start
    /// (`crate::db::view_token_at_start`), for a view-only dashboard started beside the control plane.
    pub view_token_at_start: Option<(String, PathBuf)>,
    /// `support`: support access windows (`crate::support`), off unless `windows` is set. The relay token's hash is
    /// read from its file at start.
    pub support: crate::support::Settings,
    /// `attestation`: the apps whose attestations confirm phones and Macs, and where Google's revocation list is
    /// fetched from (`crate::attestation`). None: no device is confirmed here.
    pub attestation: Option<crate::attestation::Settings>,
    /// `tls`: HTTPS served by the control plane itself, with a certificate of its own (`crate::tls`).
    pub tls: Option<crate::tls::TlsSettings>,
}

impl Settings {
    /// The key log's witnesses: `key_log_witnesses`, or what `key_log_witnesses_file` holds (none while the file isn't
    /// there). A file that's there but wrong is refused, as the same list in control.yaml would be.
    pub fn key_log_witnesses(&self) -> anyhow::Result<Vec<crate::audit::Witness>> {
        let Some(f) = &self.key_log_witnesses_file else {
            return Ok(self.key_log_witnesses.clone());
        };
        match std::fs::read_to_string(f) {
            Ok(text) => {
                let list: Vec<WitnessFile> = serde_json::from_str(&text)
                    .map_err(|e| anyhow::anyhow!("key_log_witnesses_file: reading {}: {e}", f.display()))?;
                witnesses("key_log_witnesses_file", &list)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => anyhow::bail!("key_log_witnesses_file: reading {}: {e}", f.display()),
        }
    }

    /// The dashboard's address: `dashboard`, or what `dashboard_file` holds (None while the file isn't there).
    pub fn dashboard_address(&self) -> anyhow::Result<Option<String>> {
        let Some(f) = &self.dashboard_file else {
            return Ok(self.dashboard.clone());
        };
        match std::fs::read_to_string(f) {
            Ok(text) => address("dashboard_file", "the dashboard's", Some(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::warn!(file = %f.display(), "dashboard_file: not there, so no dashboard address yet");
                Ok(None)
            }
            Err(e) => anyhow::bail!("dashboard_file: reading {}: {e}", f.display()),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

/// `~/.config/fleetlayer/control.yaml` (or under `$XDG_CONFIG_HOME`).
pub fn default_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("fleetlayer/control.yaml")
}

impl Settings {
    /// The named file (which must exist), else the default one when it exists and no --db was given, else nothing.
    pub fn load(named: Option<&Path>, db_given: bool) -> anyhow::Result<Settings> {
        let path = match named {
            Some(p) => p.to_path_buf(),
            None if !db_given && default_path().is_file() => default_path(),
            None => return Ok(Settings::default()),
        };
        let text = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> anyhow::Result<Settings> {
        let f: File = if text.trim().is_empty() { File::default() } else { yaml_serde::from_str(text)? };
        let mut policy = vec![];
        for p in &f.policy_files {
            let mut s: policy_files::Source = p.parse().map_err(|e: String| anyhow::anyhow!(e))?;
            s.path = expand(&s.path.display().to_string());
            policy.push(s);
        }
        let signin = address("signin", "the sign-in service's", f.signin.as_deref())?;
        let dashboard = address("dashboard", "the dashboard's", f.dashboard.as_deref())?;
        let (pause, overflow) = f.usage.map(|u| (u.pause, u.overflow)).unwrap_or_default();
        let pausing = pausing(pause)?;
        let overflow = overflow.unwrap_or_default();
        if let Some(cap) = overflow.away_cap
            && !(cap.is_finite() && cap > 0.0)
        {
            anyhow::bail!(
                "usage.overflow.away_cap: {cap} isn't an amount an hour above zero (leave it out for no cap)"
            );
        }
        let overflow = crate::overflow::Overflow {
            away_cap: overflow.away_cap,
            presence_from: overflow
                .presence_from
                .iter()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .collect(),
            all: match overflow.sessions.as_deref().map(str::trim) {
                None | Some("none") => false,
                Some("all") => true,
                Some(other) => anyhow::bail!(
                    "usage.overflow.sessions: {other:?} isn't none or all (choose sessions one by one with \
                     `fleetlayer session overflow`)"
                ),
            },
        };
        Ok(Settings {
            db: f.db.as_deref().map(expand),
            listen: f.listen,
            hooks_listen: f.hooks_listen,
            door_listen: f.door_listen,
            door_trusted_proxies: f
                .door_trusted_proxies
                .unwrap_or_else(|| vec!["127.0.0.1".into(), "::1".into()])
                .iter()
                .map(|r| {
                    crate::node_tokens::parse_range(r).map_err(|e| anyhow::anyhow!("door_trusted_proxies: {r}: {e}"))
                })
                .collect::<anyhow::Result<_>>()?,
            admin_token_file: f.admin_token_file.as_deref().map(expand),
            audit_key_file: f.audit_key_file.as_deref().map(expand),
            audit_anchor_dir: f.audit_anchor_dir.as_deref().map(expand),
            audit_retention_days: {
                let floor = crate::audit::retention::MIN_DAYS;
                anyhow::ensure!(
                    f.audit_retention_days.is_none_or(|d| d >= floor),
                    "audit_retention_days: at least {floor}, so a typo can't empty the audit log"
                );
                f.audit_retention_days
            },
            audit_archive_dir: f.audit_archive_dir.as_deref().map(expand),
            sealed_summaries: f.sealed_summaries,
            sealed_names: f.sealed_names,
            signed_policy: f.signed_policy,
            audit_witnesses: witnesses("audit_witnesses", &f.audit_witnesses)?,
            key_log_witnesses: witnesses("key_log_witnesses", &f.key_log_witnesses)?,
            key_log_witnesses_file: {
                anyhow::ensure!(
                    f.key_log_witnesses.is_empty() || f.key_log_witnesses_file.is_none(),
                    "key_log_witnesses and key_log_witnesses_file: give one or the other"
                );
                f.key_log_witnesses_file.as_deref().map(expand)
            },
            key_log_key_file: f.key_log_key_file.as_deref().map(expand),
            key_log_anchor_dir: f.key_log_anchor_dir.as_deref().map(expand),
            key_log_required: f.key_log_required,
            device_chains: f.device_chains,
            chain_approvals: f.chain_approvals,
            policy_files: policy,
            handoff_days: f.handoff_days,
            event_days: f.event_days,
            reconnect_minutes: f.reconnect_minutes,
            signin,
            dashboard,
            other_names: f
                .other_names
                .iter()
                .map(|n| {
                    let n = n.trim();
                    anyhow::ensure!(
                        !n.is_empty() && !n.contains(char::is_whitespace) && !n.contains('/'),
                        "other_names: {n:?} isn't a host name or address"
                    );
                    Ok(n.to_ascii_lowercase())
                })
                .collect::<anyhow::Result<_>>()?,
            pausing,
            overflow,
            tls: f.tls.map(|t| t.resolve(expand)).transpose()?,
            plane_signer: f
                .plane_signer
                .map(|p| {
                    anyhow::ensure!(
                        fleetlayer_plane::is_plane_id(&p.id) || p.id == crate::plane::FIRST,
                        "plane_signer.id: {:?} isn't a control plane ID (fleetlayer-plane-signer show prints it) or \
                            `first`",
                        p.id
                    );
                    Ok((p.node, p.plugin, p.id))
                })
                .transpose()?,
            peer_address: f
                .peer_address
                .map(|a| {
                    anyhow::ensure!(
                        fleetlayer_plane::join::address_ok(&a),
                        "peer_address: {a:?} must be wss:// (plain ws:// only to this machine)"
                    );
                    Ok(a)
                })
                .transpose()?,
            peer_private_addresses: f.peer_private_addresses,
            trusted_proxies: f
                .trusted_proxies
                .iter()
                .map(|r| crate::node_tokens::parse_range(r).map_err(|e| anyhow::anyhow!("trusted_proxies: {r}: {e}")))
                .collect::<anyhow::Result<_>>()?,
            push_relays: f
                .push_relays
                .map(|list| {
                    list.into_iter()
                        .map(|r| {
                            let r = r.trim().trim_end_matches('/').to_string();
                            let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|p| {
                                r.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
                            });
                            anyhow::ensure!(
                                (r.starts_with("https://") && r.len() > 8 && !r[8..].contains('/')) || local,
                                "push_relays: {r} isn't a relay's https:// address (no path)"
                            );
                            Ok(r)
                        })
                        .collect::<anyhow::Result<Vec<_>>>()
                })
                .transpose()?,
            trouble_fallback: f
                .trouble_fallback
                .map(|t| {
                    let t = t.trim().to_string();
                    anyhow::ensure!(
                        crate::route::split_target(&t).is_some() && !t.contains(char::is_whitespace),
                        "trouble_fallback: {t:?} isn't a session (<tab>@<node>)"
                    );
                    Ok(t)
                })
                .transpose()?,
            join_at_start: f
                .join_at_start
                .iter()
                .map(|j| {
                    anyhow::ensure!(
                        crate::db::valid_name(&j.node),
                        "join_at_start: {:?} isn't a node name (letters, digits, - and _)",
                        j.node
                    );
                    anyhow::ensure!(!j.token_hash_file.is_empty(), "join_at_start: {} has no token_hash_file", j.node);
                    Ok((j.node.clone(), expand(&j.token_hash_file)))
                })
                .collect::<anyhow::Result<_>>()?,
            setup_code_hash_file: f.setup_code_hash_file.as_deref().map(expand),
            dashboard_file: {
                anyhow::ensure!(
                    f.dashboard.is_none() || f.dashboard_file.is_none(),
                    "dashboard and dashboard_file: give one or the other"
                );
                f.dashboard_file.as_deref().map(expand)
            },
            support: support_settings(&f.support, &expand)?,
            attestation: {
                anyhow::ensure!(
                    f.attestation.is_none() || f.device_chains,
                    "attestation needs device_chains: true: it confirms devices on people's chains"
                );
                f.attestation.map(crate::attestation::SettingsFile::checked).transpose()?
            },
            view_token_at_start: f
                .view_token_at_start
                .map(|v| {
                    anyhow::ensure!(
                        crate::db::valid_name(&v.name),
                        "view_token_at_start: {:?} isn't a token name (letters, digits, - and _)",
                        v.name
                    );
                    anyhow::ensure!(!v.token_hash_file.is_empty(), "view_token_at_start: no token_hash_file");
                    Ok((v.name, expand(&v.token_hash_file)))
                })
                .transpose()?,
        })
    }
}

/// `usage.pause`, over the defaults.
fn pausing(f: Option<PauseFile>) -> anyhow::Result<crate::pausing::Pausing> {
    let mut p = crate::pausing::Pausing::default();
    let Some(f) = f else { return Ok(p) };
    let check = |m: &std::collections::BTreeMap<u8, f64>, at: &str| -> anyhow::Result<()> {
        for (t, pct) in m {
            anyhow::ensure!((1..=9).contains(t), "{at}: tier {t}: tiers are 1 (pauses first) to 9");
            anyhow::ensure!((0.0..=100.0).contains(pct), "{at}: tier {t}: {pct} isn't a share of the week (0 to 100)");
        }
        Ok(())
    };
    if let Some(t) = f.tiers {
        check(&t, "usage.pause.tiers")?;
        p.tiers = t;
    }
    for (h, m) in &f.harnesses {
        check(m, &format!("usage.pause.harnesses.{h}"))?;
    }
    p.harnesses = f.harnesses;
    if let Some(fc) = f.forecast {
        p.forecast = fc;
    }
    if let Some(sw) = f.switch {
        anyhow::ensure!(!sw.to.trim().is_empty(), "usage.pause.switch.to: name the harness to switch to (codex)");
        p.switch = Some(crate::pausing::Switch { to: sw.to.trim().to_string(), tiers: sw.tiers });
    }
    if let Some(m) = f.resume_margin {
        anyhow::ensure!((0.0..=50.0).contains(&m), "usage.pause.resume_margin: {m} isn't 0 to 50 points");
        p.resume_margin = m;
    }
    if let Some(a) = f.interrupt_after.as_deref().map(str::trim) {
        p.interrupt_after = match a {
            "off" | "never" => None,
            a => {
                let (n, unit) = a.split_at(a.find(|c: char| !c.is_ascii_digit()).unwrap_or(a.len()));
                let n: i64 =
                    n.parse().map_err(|_| anyhow::anyhow!("usage.pause.interrupt_after: {a} isn't like 10m or off"))?;
                let ms = match unit {
                    "s" => n * 1000,
                    "m" | "" => n * 60_000,
                    "h" => n * 3_600_000,
                    _ => anyhow::bail!("usage.pause.interrupt_after: {a} isn't like 10m or off"),
                };
                Some(ms)
            }
        };
    }
    Ok(p)
}

/// A service's address in `control.yaml`: an http(s) URL with nothing after its path, kept without a trailing slash.
fn address(key: &str, whose: &str, value: Option<&str>) -> anyhow::Result<Option<String>> {
    match value.map(str::trim) {
        None | Some("") => Ok(None),
        Some(u) => {
            let parsed: axum::http::Uri = u.parse().map_err(|e| anyhow::anyhow!("{key}: {u}: {e}"))?;
            anyhow::ensure!(
                matches!(parsed.scheme_str(), Some("https" | "http"))
                    && parsed.authority().is_some_and(|a| !a.as_str().contains('@') && !a.host().is_empty())
                    && parsed.query().is_none()
                    && !u.contains(['#', '?'])
                    && !u.chars().any(|c| c.is_whitespace() || c.is_control()),
                "{key}: {u}: {whose} address is an https:// URL and nothing else"
            );
            Ok(Some(u.trim_end_matches('/').to_string()))
        }
    }
}

/// The new address and proof in a `moved-to` file: a `ws://` or `wss://` URL and a nonce, or nothing.
pub fn read_moved_to(path: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines().map(str::trim);
    let url = lines.next()?.to_string();
    let nonce = lines.next().unwrap_or("").to_string();
    ((url.starts_with("ws://") || url.starts_with("wss://")) && nonce.len() >= 32).then_some((url, nonce))
}

/// Whether `nonce` is this folder's move proof, and if so whether the move is confirmed.
pub fn proof(path: &Path, nonce: &str) -> Option<bool> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let mine = v["nonce"].as_str()?;
    (mine.len() >= 32 && mine == nonce).then(|| v["confirmed"] == true)
}

/// Parse a list of witnesses (`audit_witnesses`, `key_log_witnesses`): each key a C2SP vkey, each address http(s),
/// none listed twice.
fn witnesses(field: &str, list: &[WitnessFile]) -> anyhow::Result<Vec<crate::audit::Witness>> {
    let keys = fleetlayer_tlog::witnesses::check(field, list.iter().map(|w| (w.url.as_str(), w.key.as_str())))
        .map_err(|e| anyhow::anyhow!(e))?;
    Ok(list.iter().zip(keys).map(|(w, key)| crate::audit::Witness { url: w.url.clone(), key }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_logs_witnesses_can_come_from_a_file_read_at_start() {
        let key = fleetlayer_tlog::CosignerKey::from_seed("w1.example", &[1; 32]).unwrap().cosigner().to_string();
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("witnesses.json");
        let s = Settings::parse(&format!("key_log_witnesses_file: {}\n", f.display())).unwrap();
        assert!(s.key_log_witnesses().unwrap().is_empty(), "no file yet: no witnesses");
        std::fs::write(&f, format!(r#"[{{"url": "https://w1.example/", "key": "{key}"}}]"#)).unwrap();
        let ws = s.key_log_witnesses().unwrap();
        assert_eq!((ws.len(), ws[0].url.as_str(), ws[0].key.name.as_str()), (1, "https://w1.example/", "w1.example"));
        std::fs::write(&f, "[]").unwrap();
        assert!(s.key_log_witnesses().unwrap().is_empty());
        for bad in [r#"[{"url": "ftp://w1.example/", "key": "KEY"}]"#, r#"{"url": "https://w1.example/"}"#, "[{"] {
            std::fs::write(&f, bad.replace("KEY", &key)).unwrap();
            let e = s.key_log_witnesses().unwrap_err().to_string();
            assert!(e.starts_with("key_log_witnesses_file"), "{e}");
        }
        let both =
            format!("key_log_witnesses: [{{url: https://w1.example/, key: \"{key}\"}}]\nkey_log_witnesses_file: /f\n");
        let e = Settings::parse(&both).unwrap_err().to_string();
        assert!(e.contains("one or the other"), "{e}");
        let listed =
            Settings::parse(&format!("key_log_witnesses: [{{url: https://w1.example/, key: \"{key}\"}}]\n")).unwrap();
        assert_eq!(listed.key_log_witnesses().unwrap().len(), 1);
    }

    #[test]
    fn audit_retention_has_a_floor() {
        let s = Settings::parse("audit_retention_days: 365\naudit_archive_dir: /archive\n").unwrap();
        assert_eq!((s.audit_retention_days, s.audit_archive_dir), (Some(365), Some(PathBuf::from("/archive"))));
        assert_eq!(Settings::parse("").unwrap().audit_retention_days, None, "kept for ever unless set");
        let e = Settings::parse("audit_retention_days: 7\n").unwrap_err().to_string();
        assert!(e.contains("at least 30"), "{e}");
    }

    #[test]
    fn push_relays_are_https_addresses_or_this_machine() {
        assert_eq!(Settings::parse("").unwrap().push_relays, None);
        let s = Settings::parse("push_relays: [https://push.example.com/, http://127.0.0.1:9000]\n").unwrap();
        assert_eq!(s.push_relays.unwrap(), ["https://push.example.com", "http://127.0.0.1:9000"]);
        assert_eq!(Settings::parse("push_relays: []\n").unwrap().push_relays, Some(vec![]));
        for bad in ["http://push.example.com", "https://push.example.com/v1", "http://127.0.0.1.example.com"] {
            assert!(Settings::parse(&format!("push_relays: [{bad}]\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_trouble_fallback_is_a_session() {
        let s = Settings::parse("trouble_fallback: ' lead@laptop '").unwrap();
        assert_eq!(s.trouble_fallback.as_deref(), Some("lead@laptop"));
        assert!(Settings::parse("").unwrap().trouble_fallback.is_none());
        for bad in ["lead", "@laptop", "lead@", "le ad@laptop"] {
            let e = Settings::parse(&format!("trouble_fallback: '{bad}'")).unwrap_err().to_string();
            assert!(e.contains("isn't a session"), "{bad}: {e}");
        }
    }

    #[test]
    fn a_settings_file_names_everything_serve_takes() {
        let s = Settings::parse(
            "db: /s/control.db\nlisten: 10.0.0.5:7600\nhooks_listen: 127.0.0.1:7601\nadmin_token_file: /s/admin-token\naudit_key_file: /s/audit-key\npolicy_files: [acme=/p/acme.yaml, /p/first.yaml]\nhandoff_days: 14\n",
        )
        .unwrap();
        assert_eq!(s.db.as_deref(), Some(Path::new("/s/control.db")));
        assert_eq!(s.listen, Some("10.0.0.5:7600".parse().unwrap()));
        assert_eq!(s.admin_token_file.as_deref(), Some(Path::new("/s/admin-token")));
        assert_eq!(s.policy_files.len(), 2);
        assert_eq!(s.handoff_days, Some(14));
        assert_eq!(s.policy_files[0].tenant.as_deref(), Some("acme"));
        assert!(Settings::parse("").unwrap().db.is_none());
        assert!(Settings::parse("lisen: 1.2.3.4:1\n").is_err(), "a misspelt setting is refused");
        assert_eq!(
            Settings::parse("signin: https://signin.example.com/\n").unwrap().signin.as_deref(),
            Some("https://signin.example.com")
        );
        for bad in [
            "signin.example.com",
            "javascript:alert(1)",
            "https://a@signin.example.com",
            "https://signin.example.com/?x=1",
            "https://signin.example.com/#x",
        ] {
            assert!(Settings::parse(&format!("signin: \"{bad}\"\n")).is_err(), "{bad}");
            assert!(Settings::parse(&format!("dashboard: \"{bad}\"\n")).is_err(), "{bad}");
        }
        assert_eq!(
            Settings::parse("dashboard: https://fleet.example.com/\n").unwrap().dashboard.as_deref(),
            Some("https://fleet.example.com")
        );
    }

    #[test]
    fn usage_pause_settings_override_the_defaults_and_bad_ones_are_named() {
        let s = Settings::parse("").unwrap();
        assert_eq!(s.pausing, crate::pausing::Pausing::default());
        assert!(!s.overflow.all, "no session spends money by default");
        let s = Settings::parse(
            "usage:\n  pause:\n    tiers: {1: 40, 2: 20}\n    harnesses: {codex: {1: 50}}\n    forecast: []\n    resume_margin: 10\n    interrupt_after: off\n",
        )
        .unwrap();
        assert_eq!(s.pausing.tiers.get(&1), Some(&40.0));
        assert_eq!(s.pausing.harnesses["codex"].get(&1), Some(&50.0));
        assert!(s.pausing.forecast.is_empty());
        assert_eq!((s.pausing.resume_margin, s.pausing.interrupt_after), (10.0, None));
        let s = Settings::parse("usage:\n  pause:\n    switch: {to: codex, tiers: [1]}\n").unwrap();
        assert_eq!(s.pausing.switch, Some(crate::pausing::Switch { to: "codex".into(), tiers: vec![1] }));
        let s = Settings::parse("usage:\n  pause:\n    interrupt_after: 90s\n").unwrap();
        assert_eq!(s.pausing.interrupt_after, Some(90_000));
        let e = Settings::parse("usage:\n  pause:\n    tiers: {1: 140}\n").unwrap_err().to_string();
        assert!(e.contains("isn't a share of the week"), "{e}");
        assert!(Settings::parse("usage:\n  pause:\n    interrupt_after: soon\n").is_err());
        assert!(Settings::parse("usage:\n  overflow:\n    sessions: all\n").unwrap().overflow.all);
        assert!(!Settings::parse("usage:\n  overflow:\n    sessions: none\n").unwrap().overflow.all);
        let e = Settings::parse("usage:\n  overflow:\n    sessions: some\n").unwrap_err().to_string();
        assert!(e.contains("isn't none or all"), "{e}");
        // The old per-tier list went with sc-12809: the choice is per session now.
        assert!(Settings::parse("usage:\n  pause:\n    overflow_spends: [2]\n").is_err());
        assert_eq!(s.overflow.away_cap, None, "no cap unless the person sets one");
        let capped = Settings::parse("usage:\n  overflow:\n    sessions: all\n    away_cap: 15\n").unwrap();
        assert_eq!(capped.overflow.away_cap, Some(15.0));
        assert!(capped.overflow.presence_from.is_empty(), "no node speaks for the person unless they name one");
        let from = Settings::parse("usage:\n  overflow:\n    away_cap: 15\n    presence_from: [hub]\n").unwrap();
        assert_eq!(from.overflow.presence_from, vec!["hub".to_string()]);
        for bad in ["0", "-3", ".nan"] {
            let e = Settings::parse(&format!("usage:\n  overflow:\n    away_cap: {bad}\n")).unwrap_err().to_string();
            assert!(e.contains("away_cap"), "{bad}: {e}");
        }
    }

    #[test]
    fn moved_to_holds_a_link_url_and_a_proof_or_nothing() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(MOVED_TO);
        assert_eq!(read_moved_to(&f), None);
        let nonce = "n".repeat(32);
        std::fs::write(&f, format!("wss://control.example/v1/link\n{nonce}\n")).unwrap();
        assert_eq!(read_moved_to(&f), Some(("wss://control.example/v1/link".into(), nonce.clone())));
        std::fs::write(&f, "wss://control.example/v1/link\n").unwrap();
        assert_eq!(read_moved_to(&f), None, "no proof, no move");
        std::fs::write(&f, format!("http://nope\n{nonce}\n")).unwrap();
        assert_eq!(read_moved_to(&f), None);
        let p = d.path().join(PROOF);
        assert_eq!(proof(&p, &nonce), None);
        std::fs::write(&p, format!("{{\"nonce\":\"{nonce}\",\"confirmed\":false}}")).unwrap();
        assert_eq!(proof(&p, &nonce), Some(false));
        assert_eq!(proof(&p, &"x".repeat(32)), None);
        assert_eq!(proof(&p, ""), None);
        std::fs::write(&p, format!("{{\"nonce\":\"{nonce}\",\"confirmed\":true}}")).unwrap();
        assert_eq!(proof(&p, &nonce), Some(true));
    }

    #[test]
    fn a_cells_dashboard_address_and_view_token_come_from_files() {
        let d = tempfile::tempdir().unwrap();
        let url = d.path().join("dashboard-url");
        let s = Settings::parse(&format!(
            "dashboard_file: {}\nview_token_at_start: {{ name: dashboard, token_hash_file: /s/view }}\n",
            url.display()
        ))
        .unwrap();
        assert_eq!(s.view_token_at_start, Some(("dashboard".into(), PathBuf::from("/s/view"))));
        assert_eq!(s.dashboard_address().unwrap(), None, "not there yet");
        std::fs::write(&url, "https://acme.cells.example/\n").unwrap();
        assert_eq!(s.dashboard_address().unwrap().as_deref(), Some("https://acme.cells.example"));
        std::fs::write(&url, "https://acme.cells.example/?x").unwrap();
        assert!(s.dashboard_address().is_err(), "checked as dashboard: is");
        assert!(Settings::parse("dashboard: https://a.example\ndashboard_file: /f\n").is_err(), "one or the other");
        assert!(Settings::parse("view_token_at_start: { name: \"a b\", token_hash_file: /f }\n").is_err());
        assert_eq!(
            Settings::parse("dashboard: https://a.example\n").unwrap().dashboard_address().unwrap().as_deref(),
            Some("https://a.example")
        );
    }
}
