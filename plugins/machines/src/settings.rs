//! `machines.yaml`, on the provisioner's node: the accounts it rents from, the kinds of machine (profiles) agents may
//! ask for, and the limits on spending. Agents ask for a profile by name and never pass a server type, an image or a
//! script, so the policy and the limits can reason about what a call costs (`docs/plugins/machines.md`).
//!
//! ```yaml
//! fleet: home                       # names this fleet's resources at the provider (default: the provisioner's node)
//! accounts:
//!   hetzner-main:
//!     provider: hetzner
//!     token_file: ~/.config/fleetlayer/secrets/hetzner-machines   # the token alone, or HCLOUD_TOKEN=...
//! profiles:
//!   build:
//!     description: A build box for Rust and Docker builds
//!     account: hetzner-main
//!     type: ccx33
//!     location: [fsn1, nbg1]        # tried in order when one has no capacity
//!     image: debian-13
//!     node:
//!       name: "build-{n}"
//!       team: infra
//!       template: ~/.config/fleetlayer/machines/build.node.yaml
//!     setup: [~/.config/fleetlayer/machines/build-setup.sh]
//!     ready: [claude-accounts]
//!     max: 2
//!     lifetime: 12h
//!     max_lifetime: 24h
//! limits:
//!   month: { limit: 150, currency: EUR, at_limit: pause }
//!   machines: 5
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    Hetzner,
    /// Directories on this machine, for tests and trying the plugin out: each "server" is a folder.
    Local,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub provider: ProviderKind,
    /// The provider's API token: the token alone, or a line `HCLOUD_TOKEN=...` (a file the 1Password plugin writes).
    /// Mode 0600, this Unix user's.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// `local` only: where its machines' folders go.
    #[serde(default)]
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Reach {
    /// `tunnel` when the control plane's address is loopback or private, else `direct`.
    #[default]
    Auto,
    /// The box links to the control plane's address itself.
    Direct,
    /// The provisioner keeps an SSH tunnel to the box that forwards only the link and the join.
    Tunnel,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Install {
    /// `self`: the provisioner's own installed release, when the box's platform is the provisioner's.
    Word(String),
    /// A release tarball for the box's platform, checked against `sha256` before it's copied over.
    Tarball { tarball: PathBuf, sha256: String },
}

impl Default for Install {
    fn default() -> Self {
        Install::Word("self".into())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    /// The node's name, with `{n}` for a number: `build-{n}` is build-1, build-2... A paused machine keeps its name.
    pub name: String,
    /// The team that owns the machine's node (the caller is shared in). The policy's `provisioners:` entry names the
    /// same team.
    pub team: String,
    /// The node.yaml the box gets, with `{name}` for the node's name. No secrets in it.
    pub template: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseSpec {
    /// The pool its kinds are members of: for the person reading the settings (the leases settings say it).
    #[allow(dead_code, reason = "read by the person, not the plugin: the leases settings say which pool")]
    pub pool: Option<String>,
    /// The leases authority, `<node>` or `<tool>@<node>`, when more than one shares a `leases` tool.
    #[serde(default)]
    pub at: Option<String>,
    /// One lease kind per machine (`rented-build-1`...): a machine marks its kind up when ready, down when it pauses.
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum IdleSignal {
    #[serde(rename = "lease.idle")]
    LeaseIdle,
    #[serde(rename = "node.idle")]
    NodeIdle,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idle {
    pub pause_after: IdleSignal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum WakeSignal {
    #[serde(rename = "lease.queue")]
    LeaseQueue,
}

/// `wake: { on: lease.queue, after: 5m }` as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeSpec {
    #[allow(dead_code, reason = "parsed so a misspelt wake signal is refused; one kind of signal so far")]
    pub on: WakeSignal,
    #[serde(default)]
    pub after: Option<String>,
}

/// Start a machine when builds have waited for its lease kind: off unless the profile asks.
#[derive(Debug, Clone)]
pub struct Wake {
    /// How long someone must have waited before a machine is started for them (5 minutes by default).
    pub after: SignedDuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PauseMode {
    /// Snapshot, then delete the server: zero cost while paused but the snapshot's.
    #[default]
    Snapshot,
    /// Destroy instead: for boxes that handle secrets, whose disks shouldn't be kept at the provider.
    Destroy,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pause {
    #[serde(default)]
    pub mode: PauseMode,
    /// false: a fresh node key at every resume (re-approvals), instead of the key copied off and put back.
    #[serde(default = "yes")]
    pub keep_key: bool,
}

fn yes() -> bool {
    true
}

impl Default for Pause {
    fn default() -> Self {
        Pause { mode: PauseMode::default(), keep_key: true }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn list(&self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    #[serde(default)]
    description: String,
    account: String,
    #[serde(rename = "type")]
    server_type: String,
    location: OneOrMany,
    #[serde(default = "debian")]
    image: String,
    #[serde(default = "yes")]
    ipv4: bool,
    #[serde(default)]
    ipv6: bool,
    #[serde(default = "agent")]
    user: String,
    node: NodeSpec,
    #[serde(default)]
    setup: Vec<PathBuf>,
    #[serde(default)]
    ready: Vec<String>,
    #[serde(default)]
    lease: Option<LeaseSpec>,
    #[serde(default)]
    max: Option<u32>,
    #[serde(default)]
    lifetime: Option<String>,
    #[serde(default)]
    max_lifetime: Option<String>,
    #[serde(default)]
    idle: Option<Idle>,
    #[serde(default)]
    wake: Option<WakeSpec>,
    #[serde(default)]
    pause: Pause,
    #[serde(default)]
    paused: Option<Paused>,
    #[serde(default)]
    reach: Reach,
    #[serde(default)]
    install: Install,
    #[serde(default)]
    drain_timeout: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Paused {
    destroy_after: Option<String>,
}

fn debian() -> String {
    "debian-13".into()
}

fn agent() -> String {
    "agent".into()
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub description: String,
    pub account: String,
    pub server_type: String,
    pub locations: Vec<String>,
    pub image: String,
    pub ipv4: bool,
    pub ipv6: bool,
    pub user: String,
    pub node: NodeSpec,
    pub setup: Vec<PathBuf>,
    pub ready: Vec<String>,
    pub lease: Option<LeaseSpec>,
    pub max: u32,
    pub lifetime: SignedDuration,
    pub max_lifetime: SignedDuration,
    pub idle: Option<Idle>,
    pub wake: Option<Wake>,
    pub pause: Pause,
    pub destroy_after: Option<SignedDuration>,
    pub reach: Reach,
    pub install: Install,
    pub drain_timeout: SignedDuration,
}

impl Profile {
    /// The node name for number `n`.
    pub fn node_name(&self, n: u32) -> String {
        self.node.name.replace("{n}", &n.to_string())
    }

    /// The number in `name`, if it's one of this profile's names.
    #[allow(dead_code, reason = "used by the engine's tests and the names it reads back")]
    pub fn number_of(&self, name: &str) -> Option<u32> {
        let (pre, post) = self.node.name.split_once("{n}")?;
        name.strip_prefix(pre)?.strip_suffix(post)?.parse().ok()
    }

    /// The lease kind a machine of this profile marks up and down: its number's (`build-2` the second kind).
    pub fn lease_kind(&self, name: &str) -> Option<&str> {
        let n = self.number_of(name)? as usize;
        self.lease.as_ref()?.kinds.get(n.checked_sub(1)?).map(String::as_str)
    }

    /// The number of the machine a lease kind belongs to (the first kind is machine 1), within the profile's max.
    pub fn number_for_kind(&self, kind: &str) -> Option<u32> {
        let i = self.lease.as_ref()?.kinds.iter().position(|k| k == kind)? as u32 + 1;
        (i <= self.max).then_some(i)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AtLimit {
    /// Pause every machine (drained first).
    #[default]
    Pause,
    /// Refuse new machines and resumes; leave running ones.
    Refuse,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Month {
    pub limit: f64,
    #[serde(default = "eur")]
    pub currency: String,
    #[serde(default)]
    pub at_limit: AtLimit,
}

fn eur() -> String {
    "EUR".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Required: a figure the person chose.
    pub month: Month,
    /// Machines at once, running or paused, across every profile.
    #[serde(default = "three")]
    pub machines: u32,
}

fn three() -> u32 {
    3
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    fleet: Option<String>,
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
    #[serde(default)]
    profiles: BTreeMap<String, RawProfile>,
    limits: Option<Limits>,
    #[serde(default)]
    unknown: Unknown,
}

/// What the reconcile does with servers and snapshots carrying this fleet's label that no machine owns: they're
/// always counted against the limits and shown as a problem; `delete` also deletes them once two reconciles in a row
/// have found them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Unknown {
    #[default]
    Report,
    Delete,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub fleet: Option<String>,
    pub accounts: BTreeMap<String, Account>,
    pub profiles: BTreeMap<String, Profile>,
    pub limits: Limits,
    pub unknown: Unknown,
}

impl Settings {
    /// The profile whose names `name` falls under.
    #[allow(dead_code, reason = "used by the engine's tests and the names it reads back")]
    pub fn profile_of(&self, name: &str) -> Option<&Profile> {
        self.profiles.values().find(|p| p.number_of(name).is_some())
    }
}

/// `12h`, `30m`, `30d`, `90s`.
pub fn parse_duration(s: &str) -> Result<SignedDuration, String> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = n.parse().map_err(|_| format!("{s:?} isn't like 30m, 12h or 30d"))?;
    let secs = match unit {
        "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        _ => return Err(format!("{s:?} isn't like 30m, 12h or 30d")),
    };
    if secs <= 0 {
        return Err(format!("{s:?} is no time at all"));
    }
    Ok(SignedDuration::from_secs(secs))
}

/// A duration in words: 12h, 30m, 2d.
pub fn words(d: SignedDuration) -> String {
    let s = d.as_secs();
    if s % 86_400 == 0 {
        format!("{}d", s / 86_400)
    } else if s % 3600 == 0 {
        format!("{}h", s / 3600)
    } else if s % 60 == 0 {
        format!("{}m", s / 60)
    } else {
        format!("{s}s")
    }
}

fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

fn expand(home: &Path, p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p.to_path_buf(),
    }
}

/// Read and check a settings file's text. `home` expands `~` in paths.
pub fn parse(text: &str, home: &Path) -> Result<Settings, String> {
    let raw: Raw = yaml_serde::from_str(text).map_err(|e| e.to_string())?;
    let mut problems = vec![];
    if let Some(f) = &raw.fleet
        && !valid_label(f)
    {
        problems.push(format!("fleet {f:?}: letters, digits, - and _, at most 40"));
    }
    let limits = match raw.limits {
        Some(l) => l,
        None => {
            problems.push(
                "limits.month is required: the most this provisioner may spend in a month (limits: {month: {limit: 50, \
                 currency: EUR}})"
                    .into(),
            );
            Limits { month: Month { limit: 0.0, currency: eur(), at_limit: AtLimit::Pause }, machines: 3 }
        }
    };
    if limits.month.limit.is_nan() || limits.month.limit <= 0.0 {
        problems.push("limits.month.limit must be more than 0".into());
    }
    if limits.machines == 0 {
        problems.push("limits.machines must be at least 1".into());
    }
    let mut accounts = BTreeMap::new();
    for (name, mut a) in raw.accounts {
        if !valid_label(&name) {
            problems.push(format!("account {name:?}: letters, digits, - and _"));
        }
        match a.provider {
            ProviderKind::Hetzner if a.token_file.is_none() => {
                problems.push(format!("account {name}: token_file is required for hetzner"))
            }
            ProviderKind::Local if a.root.is_none() => problems.push(format!("account {name}: root is required")),
            _ => {}
        }
        a.token_file = a.token_file.map(|p| expand(home, &p));
        a.root = a.root.map(|p| expand(home, &p));
        accounts.insert(name, a);
    }
    let mut profiles = BTreeMap::new();
    for (name, r) in raw.profiles {
        let mut bad = |m: String| problems.push(format!("profile {name}: {m}"));
        if !valid_label(&name) {
            bad("a profile's name is letters, digits, - and _".into());
        }
        if !accounts.contains_key(&r.account) {
            bad(format!("account {} isn't in accounts:", r.account));
        }
        let pattern = &r.node.name;
        match pattern.split_once("{n}") {
            Some((pre, post)) if pre.len() >= 2 && !pre.contains('{') && !post.contains('{') => {}
            _ => bad(format!("node.name {pattern:?} needs {{n}} after at least two characters (build-{{n}})")),
        }
        let dur = |s: &Option<String>, default: &str, bad: &mut dyn FnMut(String)| -> SignedDuration {
            match parse_duration(s.as_deref().unwrap_or(default)) {
                Ok(d) => d,
                Err(e) => {
                    bad(e);
                    SignedDuration::from_secs(3600)
                }
            }
        };
        let tunnel = r.reach == Reach::Tunnel;
        let lifetime = dur(&r.lifetime, if tunnel { "4h" } else { "12h" }, &mut bad);
        let max_lifetime = dur(&r.max_lifetime, if tunnel { "8h" } else { "24h" }, &mut bad);
        if lifetime > max_lifetime {
            bad("lifetime is longer than max_lifetime".into());
        }
        let drain_timeout = dur(&r.drain_timeout, "30m", &mut bad);
        let destroy_after =
            r.paused.as_ref().and_then(|p| p.destroy_after.as_ref()).map(|d| dur(&Some(d.clone()), "30d", &mut bad));
        let max = r.max.unwrap_or(3);
        if max == 0 {
            bad("max must be at least 1".into());
        }
        if let Some(l) = &r.lease
            && (l.kinds.len() as u32) < max
        {
            bad(format!("lease.kinds names {} kinds for a max of {max}: one per machine", l.kinds.len()));
        }
        if let Some(i) = &r.idle {
            if i.pause_after == IdleSignal::LeaseIdle && r.lease.is_none() {
                bad("idle: { pause_after: lease.idle } needs lease: { kinds: [...] }: the kinds whose idleness counts"
                    .into());
            }
            // node.idle only comes from nodes that say when they're idle.
            if i.pause_after == IdleSignal::NodeIdle
                && let Ok(t) = std::fs::read_to_string(expand(home, &r.node.template))
                && let Ok(v) = yaml_serde::from_str::<serde_json::Value>(&t)
                && v["capacity"]["idle_after"].is_null()
            {
                bad("idle: { pause_after: node.idle } needs capacity.idle_after in the node template (how long \
                     before its node counts as idle, like 30m)"
                    .into());
            }
        }
        let wake = r.wake.as_ref().map(|w| {
            if r.lease.is_none() {
                bad("wake: { on: lease.queue } needs lease: { kinds: [...] }: the kinds whose queues start machines"
                    .into());
            }
            let after = dur(&w.after, "5m", &mut bad);
            if after < SignedDuration::from_mins(1) {
                bad("wake.after is at least 1m: one short wait shouldn't start a machine".into());
            }
            Wake { after }
        });
        let locations = r.location.list();
        if locations.is_empty() {
            bad("location names at least one".into());
        }
        match &r.install {
            Install::Word(w) if w != "self" => bad(format!("install {w:?}: self, or {{tarball, sha256}}")),
            Install::Tarball { sha256, .. } if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) => {
                bad("install.sha256 is the tarball's SHA-256, 64 hex digits".into())
            }
            _ => {}
        }
        if !valid_label(&r.user) {
            bad(format!("user {:?}: a Unix user name", r.user));
        }
        let install = match r.install {
            Install::Tarball { tarball, sha256 } => Install::Tarball { tarball: expand(home, &tarball), sha256 },
            w => w,
        };
        let node = NodeSpec { template: expand(home, &r.node.template), ..r.node };
        profiles.insert(
            name.clone(),
            Profile {
                name,
                description: r.description,
                account: r.account,
                server_type: r.server_type,
                locations,
                image: r.image,
                ipv4: r.ipv4,
                ipv6: r.ipv6,
                user: r.user,
                node,
                setup: r.setup.iter().map(|p| expand(home, p)).collect(),
                ready: r.ready,
                lease: r.lease,
                max,
                lifetime,
                max_lifetime,
                idle: r.idle,
                wake,
                pause: r.pause,
                destroy_after,
                reach: r.reach,
                install,
                drain_timeout,
            },
        );
    }
    // Two profiles' names must never overlap: a machine's name says which profile it is.
    let list: Vec<&Profile> = profiles.values().collect();
    for (i, a) in list.iter().enumerate() {
        for b in &list[i + 1..] {
            let (pa, _) = a.node.name.split_once("{n}").unwrap_or_default();
            let (pb, _) = b.node.name.split_once("{n}").unwrap_or_default();
            if pa.starts_with(pb) || pb.starts_with(pa) {
                problems.push(format!("profiles {} and {} have names that overlap ({pa}, {pb})", a.name, b.name));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(Settings { fleet: raw.fleet, accounts, profiles, limits, unknown: raw.unknown })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "accounts:\n  h: { provider: hetzner, token_file: ~/t }\nprofiles:\n  build:\n    account: h\n    type: cx22\n    location: [fsn1, nbg1]\n    node: { name: \"build-{n}\", team: infra, template: ~/b.yaml }\n    max: 2\nlimits:\n  month: { limit: 50 }\n";

    #[test]
    fn a_good_file_reads_with_its_defaults() {
        let s = parse(GOOD, Path::new("/home/p")).unwrap();
        let b = &s.profiles["build"];
        assert_eq!(b.locations, ["fsn1", "nbg1"]);
        assert_eq!((b.lifetime.as_secs(), b.max_lifetime.as_secs()), (12 * 3600, 24 * 3600));
        assert_eq!(b.node.template, Path::new("/home/p/b.yaml"));
        assert_eq!(s.accounts["h"].token_file.as_deref(), Some(Path::new("/home/p/t")));
        assert_eq!((b.node_name(3), b.number_of("build-3"), b.number_of("buildx")), ("build-3".into(), Some(3), None));
        assert_eq!(s.profile_of("build-12").map(|p| p.name.as_str()), Some("build"));
        assert_eq!(s.limits.month.currency, "EUR");
        assert_eq!(b.install, Install::Word("self".into()));
    }

    #[test]
    fn idle_pauses_need_node_idle_from_the_template() {
        let dir = tempfile::tempdir().unwrap();
        let with = |tpl: &str| {
            std::fs::write(dir.path().join("b.yaml"), tpl).unwrap();
            parse(&GOOD.replace("max: 2", "max: 2\n    idle: { pause_after: node.idle }"), dir.path())
        };
        let ok = with("control: { url: wss://c/v1/link }\ncapacity: { idle_after: 30m }\n").unwrap();
        assert!(matches!(ok.profiles["build"].idle, Some(Idle { pause_after: IdleSignal::NodeIdle })));
        let e = with("control: { url: wss://c/v1/link }\n").unwrap_err();
        assert!(e.contains("capacity.idle_after"), "{e}");
    }

    #[test]
    fn mistakes_are_named() {
        for (bad, says) in [
            (GOOD.replace("limits:\n  month: { limit: 50 }\n", ""), "limits.month is required"),
            (GOOD.replace("account: h", "account: x"), "account x"),
            (GOOD.replace("build-{n}", "build"), "needs {n}"),
            (GOOD.replace("max: 2", "max: 2\n    lifetime: 30h"), "longer than max_lifetime"),
            (GOOD.replace("max: 2", "max: 2\n    lease: { kinds: [a] }"), "one per machine"),
            (GOOD.replace("max: 2", "max: 2\n    idle: { pause_after: lease.idle }"), "needs lease:"),
            (GOOD.replace("max: 2", "max: 2\n    wake: { on: lease.queue }"), "needs lease:"),
            (GOOD.replace("max: 2", "max: 2\n    lease: { kinds: [a, b] }\n    wake: { on: lease.queue, after: 30s }"), "at least 1m"),
            (GOOD.replace("max: 2", "max: 2\n    lease: { kinds: [a, b] }\n    wake: { on: node.full }"), "unknown variant"),
            (GOOD.replace("token_file: ~/t", "token_file: ~/t, extra: 1"), "unknown field"),
            (GOOD.replace("max: 2", "max: 2\n    install: { tarball: x.tgz, sha256: abc }"), "64 hex"),
            (GOOD.replace("profiles:\n", "profiles:\n  b2:\n    account: h\n    type: cx22\n    location: fsn1\n    node: { name: \"build-x{n}\", team: infra, template: b }\n"), "overlap"),
        ] {
            let e = parse(&bad, Path::new("/h")).unwrap_err();
            assert!(e.contains(says), "{says}: {e}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s").unwrap().as_secs(), 90);
        assert_eq!(parse_duration("2d").unwrap().as_secs(), 172_800);
        assert!(parse_duration("0h").is_err() && parse_duration("h").is_err() && parse_duration("5w").is_err());
        assert_eq!(words(SignedDuration::from_secs(7200)), "2h");
    }
}
