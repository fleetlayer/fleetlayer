//! The cell manager's settings: one YAML file, mounted from a ConfigMap the manager itself can't write (its
//! admission policy keeps its writes inside `cell-*` namespaces). The releases listed here are the only images a
//! cell runs; the admission policy's parameters (`fleetlayer-cells policy`) are made from the same file, so a cell
//! the manager renders is one the cluster admits.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

/// Every cell lives in a namespace named this, followed by the cell's name.
pub const NAMESPACE_PREFIX: &str = "cell-";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The namespace the manager runs in (its service account, its own settings). Cells reach its health checks
    /// from there.
    #[serde(default = "default_manager_namespace")]
    pub manager_namespace: String,
    /// Released versions a cell may run, newest last. Each image is named by digest (`@sha256:…`), never by tag.
    pub releases: Vec<Release>,
    /// The cell's database volume: a local volume on the node (k3s's `local-path`), so a cell is pinned to the node
    /// its volume is on, and moving it means restoring from its replica on another node.
    #[serde(default)]
    pub storage: Storage,
    /// Where each cell's database is streamed (Litestream, S3-compatible), each cell to a bucket of its own. Read by
    /// `fleetlayer-cells create`, which writes it into the cell's `cell-replica` Secret with the bucket's keys: the
    /// manager never decides where a cell's database goes.
    pub replica: Replica,
    #[serde(default)]
    pub network: Network,
    #[serde(default)]
    pub health: Health,
    #[serde(default)]
    pub heartbeat: Option<Heartbeat>,
    /// Failing cells over from a lost node by themselves (`failover.rs`).
    #[serde(default)]
    pub failover: crate::failover::Failover,
    /// The provisioner, which makes cells on signed requests (`fleetlayer-cells provision`). Optional.
    #[serde(default)]
    pub provisioner: Option<crate::provision::Settings>,
    /// The purger, which deletes what's left of deleted cells (`fleetlayer-cells purge`). Optional.
    #[serde(default)]
    pub purger: Option<crate::purge::Settings>,
    #[serde(default)]
    pub resources: Resources,
    /// Cells serve HTTPS themselves behind a passthrough ingress (docs/tls.md, docs/cells.md "HTTPS"). Optional.
    #[serde(default)]
    pub tls: Option<Tls>,
    /// Where the manager answers its own `/healthz` (and nothing else).
    #[serde(default = "default_listen")]
    pub listen: String,
}

fn default_manager_namespace() -> String {
    "fleetlayer-cells".into()
}
fn default_listen() -> String {
    "0.0.0.0:7700".into()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Release {
    /// What `Cell.spec.release` names: the version (`0.5.0`).
    pub name: String,
    /// `fleetlayer-control`'s image, by digest.
    pub control: String,
    /// The cell tools image (`fleetlayer-cells` and `litestream`), by digest: the restore step and the replication
    /// sidecar.
    pub tools: String,
    /// The node image (`fleetlayer-node` and its plugins), by digest: the cell's plane signer runs on it. A release
    /// without one runs no signer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    /// The dashboard's image (`fleetlayer-dashboard`; the node image carries it too), by digest: each cell runs a
    /// view-only dashboard of its own. A release without one runs no dashboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    #[serde(default = "default_storage_class")]
    pub class: String,
    #[serde(default = "default_storage_size")]
    pub size: String,
    /// How long the volume of an earlier placement is kept after a move or failover, once the cell is healthy on its
    /// new one, in hours: if the replica turns out to have missed the last writes, the old volume still has them.
    #[serde(default = "default_keep_old_volumes_hours")]
    pub keep_old_volumes_hours: u64,
}

impl Default for Storage {
    fn default() -> Self {
        Storage {
            class: default_storage_class(),
            size: default_storage_size(),
            keep_old_volumes_hours: default_keep_old_volumes_hours(),
        }
    }
}
fn default_keep_old_volumes_hours() -> u64 {
    24
}
fn default_storage_class() -> String {
    "local-path".into()
}
fn default_storage_size() -> String {
    "2Gi".into()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Replica {
    /// The S3 endpoint (`https://<account>.r2.cloudflarestorage.com`, `http://minio.minio:9000`).
    pub endpoint: String,
    #[serde(default = "default_region")]
    pub region: String,
    /// The bucket. One shared bucket with a prefix per cell (the default prefix), or `{cell}` in the name for a
    /// bucket per cell.
    pub bucket: String,
    /// Where in the bucket a cell's replica goes, with `{cell}`; empty with a bucket per cell.
    #[serde(default = "default_prefix")]
    pub prefix: String,
    /// How each cell gets its S3 credentials: `static` (every cell the key it was created with) or `r2` (its own
    /// credentials, limited to its prefix). Different people's cells in one bucket need `r2`.
    #[serde(default)]
    pub credentials: crate::creds::CredentialsKind,
    /// How long Litestream keeps snapshots and changes within one generation.
    #[serde(default = "default_retention")]
    pub retention: String,
    #[serde(default = "default_snapshot_interval")]
    pub snapshot_interval: String,
    /// `sse-c` (the default): every object is encrypted by the storage with the cell's own key (SSE-C, sent with each
    /// request over TLS, never stored by the storage), kept in the cell's `cell-replica` Secret. `none` only for
    /// storage without SSE-C, such as a test server.
    #[serde(default)]
    pub encryption: Encryption,
    /// Accept the endpoint's certificate without checking it: a test server's self-signed certificate only.
    #[serde(default)]
    pub skip_verify: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Default)]
pub enum Encryption {
    #[default]
    #[serde(rename = "sse-c")]
    SseC,
    #[serde(rename = "none")]
    None,
}

fn default_prefix() -> String {
    "{cell}/".into()
}
fn default_region() -> String {
    "auto".into()
}
fn default_retention() -> String {
    "72h".into()
}
fn default_snapshot_interval() -> String {
    "6h".into()
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Network {
    /// Namespaces whose pods may reach a cell's API (7600) and webhooks (7601): the ingress. The manager's own
    /// namespace may always reach 7600, for health checks.
    #[serde(default)]
    pub ingress_namespaces: Vec<String>,
    /// Where a cell may connect, besides the cluster's DNS: the replica's endpoint, the relay, its peers. Every
    /// other connection is refused.
    #[serde(default)]
    pub egress: Vec<Egress>,
}

/// `tls:`: each cell gets its own certificate (TLS-ALPN-01, from inside the cell) for its names under `zone`, and a
/// Traefik route that passes its connections through by name without opening them.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    /// The DNS zone the cells' names are under: `<cell>.<zone>` (API, links, pages), `<cell>.hooks.<zone>` (webhooks)
    /// and `<cell>.dash.<zone>` (dashboard). Its DNS points every one of them at the ingress (three wildcard records).
    pub zone: String,
    /// The ACME directory each cell gets its certificate from.
    #[serde(default = "default_acme_directory")]
    pub acme_directory: String,
    /// The Traefik entry point the routes attach to (k3s's Traefik: `websecure`, port 443).
    #[serde(default = "default_entry_point")]
    pub entry_point: String,
}

fn default_acme_directory() -> String {
    "https://acme-v02.api.letsencrypt.org/directory".into()
}
fn default_entry_point() -> String {
    "websecure".into()
}

impl Tls {
    /// The cell's names, each compared whole: its API's, its webhooks' and its dashboard's.
    pub fn names(&self, cell: &str) -> CellNames {
        CellNames {
            api: format!("{cell}.{}", self.zone),
            hooks: format!("{cell}.hooks.{}", self.zone),
            dashboard: format!("{cell}.dash.{}", self.zone),
        }
    }

    fn check(&self) -> anyhow::Result<()> {
        let z = &self.zone;
        ensure!(
            z.len() <= 200
                && z.split('.').count() >= 2
                && z.split('.').all(|l| {
                    !l.is_empty()
                        && l.len() <= 63
                        && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                        && !l.starts_with('-')
                        && !l.ends_with('-')
                }),
            "tls.zone {z:?} must be a lowercase DNS name like example.com (no trailing dot, no wildcard)"
        );
        ensure!(self.acme_directory.starts_with("https://"), "tls.acme_directory must be an https:// URL");
        ensure!(
            !self.entry_point.is_empty() && self.entry_point.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "tls.entry_point {:?} isn't a Traefik entry point name",
            self.entry_point
        );
        Ok(())
    }
}

/// A cell's public host names under `tls.zone`.
#[derive(Debug, Clone, PartialEq)]
pub struct CellNames {
    pub api: String,
    pub hooks: String,
    pub dashboard: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Egress {
    pub cidr: String,
    #[serde(default)]
    pub except: Vec<String>,
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Health {
    /// How often each cell's `/healthz?strict` is checked, in seconds.
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    /// How long a cell must stay healthy on a new release before its upgrade counts as done.
    #[serde(default = "default_soak")]
    pub soak_secs: u64,
    /// How long a cell gets to become healthy after a start, a move or an upgrade before it counts as failed (an
    /// upgrade is then rolled back).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

impl Default for Health {
    fn default() -> Self {
        Health { interval_secs: default_interval(), soak_secs: default_soak(), timeout_secs: default_timeout() }
    }
}
fn default_interval() -> u64 {
    30
}
fn default_soak() -> u64 {
    120
}
fn default_timeout() -> u64 {
    300
}

impl Health {
    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.max(5))
    }
}

/// Heartbeats in Gatus's external-endpoint style: the manager pushes one per cell after each health check, and one
/// for itself after each full pass, so a manager that stops checking shows as a missing heartbeat.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    /// With `{cell}`, `{success}` (`true` or `false`) and `{error}` (URL-encoded).
    pub cell_url: Option<String>,
    /// With `{success}` and `{error}`.
    pub manager_url: Option<String>,
    /// The provisioner's, with `{success}` and `{error}`: after each renewal pass, failing when renewal failed or
    /// when it refused suspensions past `provisioner.max_suspensions_per_hour` in the last hour.
    #[serde(default)]
    pub provisioner_url: Option<String>,
    /// The node watcher's, with `{success}` and `{error}`: after each pass, failing while a node is lost or a failover
    /// guard holds, so a missing heartbeat means the watcher stopped.
    #[serde(default)]
    pub nodes_url: Option<String>,
    /// The purger's, with `{success}` and `{error}`: after each pass, failing when a purge couldn't go on (more
    /// deletions in a day than `purger.max_per_day`, a volume left behind, the bucket refusing).
    #[serde(default)]
    pub purger_url: Option<String>,
    /// A file holding the bearer token the heartbeat endpoint takes.
    pub token_file: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    #[serde(default = "default_cpu")]
    pub cpu: String,
    #[serde(default = "default_memory")]
    pub memory: String,
    #[serde(default = "default_memory_limit")]
    pub memory_limit: String,
}

impl Default for Resources {
    fn default() -> Self {
        Resources { cpu: default_cpu(), memory: default_memory(), memory_limit: default_memory_limit() }
    }
}
fn default_cpu() -> String {
    "20m".into()
}
fn default_memory() -> String {
    "48Mi".into()
}
fn default_memory_limit() -> String {
    "256Mi".into()
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let config: Config =
            yaml_serde::from_str(&text).with_context(|| format!("{} isn't a cell manager config", path.display()))?;
        config.check()?;
        Ok(config)
    }

    /// Refuse settings that would render cells the admission policy refuses, or that leave a cell unreachable.
    pub fn check(&self) -> anyhow::Result<()> {
        ensure!(!self.releases.is_empty(), "releases: list at least one release");
        let mut names = BTreeSet::new();
        for r in &self.releases {
            ensure!(names.insert(&r.name), "releases: {} is listed twice", r.name);
            let node = r.node.clone().unwrap_or_else(|| r.tools.clone());
            for (what, image) in [("control", &r.control), ("tools", &r.tools), ("node", &node)] {
                ensure!(
                    is_digest_ref(image),
                    "releases: {}'s {what} image {image} isn't named by digest (<image>@sha256:<64 hex>): a tag can \
                     be moved to another image, so the admission policy pins digests",
                    r.name
                );
            }
        }
        ensure!(
            self.replica.bucket.contains("{cell}") || self.replica.prefix.contains("{cell}"),
            "replica.bucket or replica.prefix must contain {{cell}}: each cell's replica in a place of its own"
        );
        let prefix = self.prefix("x");
        ensure!(
            crate::init::prefix_ok(&prefix),
            "replica.prefix {:?} must be empty or end in /, in lowercase letters, digits, - and /",
            self.replica.prefix
        );
        self.replica.credentials.check()?;
        if let Some(p) = &self.provisioner {
            p.check(self)?;
        }
        if let Some(p) = &self.purger {
            p.check()?;
        }
        if let Some(tls) = &self.tls {
            tls.check()?;
        }
        for ns in std::iter::once(&self.manager_namespace).chain(&self.network.ingress_namespaces) {
            ensure!(
                !ns.starts_with(NAMESPACE_PREFIX),
                "the namespace {ns} starts with {NAMESPACE_PREFIX}, which only cells' namespaces may: a cell with the \
                 matching name would map onto it"
            );
        }
        ensure!(
            self.replica.endpoint.starts_with("https://") || self.replica.endpoint.starts_with("http://"),
            "replica.endpoint must be an http(s) URL"
        );
        if self.health.soak_secs >= self.health.timeout_secs {
            bail!("health.soak_secs must be shorter than health.timeout_secs");
        }
        Ok(())
    }

    pub fn release(&self, name: &str) -> Option<&Release> {
        self.releases.iter().find(|r| r.name == name)
    }

    pub fn bucket(&self, cell: &str) -> String {
        self.replica.bucket.replace("{cell}", cell)
    }

    pub fn prefix(&self, cell: &str) -> String {
        self.replica.prefix.replace("{cell}", cell)
    }
}

/// `registry/name@sha256:<64 lowercase hex>`.
pub fn is_digest_ref(image: &str) -> bool {
    let Some((name, digest)) = image.split_once("@sha256:") else { return false };
    !name.is_empty() && digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A cell's name: a DNS label short enough that `cell-<name>` is one too.
pub fn check_cell_name(name: &str) -> anyhow::Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 63 - NAMESPACE_PREFIX.len()
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !name.starts_with('-')
            && !name.ends_with('-')
            // Never two dashes together: no `xn--` label, which a browser would show as a lookalike in another
            // script. The cell's name becomes its public host name (docs/tls.md).
            && !name.contains("--"),
        "a cell's name is lowercase letters, digits and single dashes, at most {} characters, not starting or ending \
         with a dash: {name:?}",
        63 - NAMESPACE_PREFIX.len()
    );
    ensure!(!RESERVED.contains(&name), "{name:?} is reserved for the service's own addresses");
    Ok(())
}

/// Names no cell may take, since each cell's name is a host name under the zone (`<cell>.<zone>`, docs/cells.md):
/// the labels that hold every cell's webhooks and dashboards, and the ones people read as the service itself.
pub const RESERVED: &[&str] = &[
    "hooks", "dash", "www", "api", "app", "admin", "account", "accounts", "auth", "login", "signin", "signup", "status",
    "mail", "email", "smtp", "docs", "help", "support", "billing", "blog", "cdn", "static", "assets", "dashboard",
    "console", "control", "staging", "test", "dev", "ns1", "ns2", "mx", "security", "abuse", "postmaster",
    "hostmaster", "webmaster", "root", "pages", "push", "cloud", "demo", "internal", "staff", "fleetlayer",
    // Mail discovery: a host at one of these could steer the domain's mail.
    "autoconfig", "autodiscover", "bimi", "mta-sts", "webmail", "imap", "pop", "ftp", "dns", "ns", "ns3",
];

pub fn namespace(cell: &str) -> String {
    format!("{NAMESPACE_PREFIX}{cell}")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> Config {
        yaml_serde::from_str(SAMPLE).unwrap()
    }

    pub const SAMPLE: &str = r#"
releases:
  - name: "0.5.0"
    control: registry.example/fleetlayer/control@sha256:1111111111111111111111111111111111111111111111111111111111111111
    tools: registry.example/fleetlayer/cells@sha256:2222222222222222222222222222222222222222222222222222222222222222
  - name: "0.5.1"
    control: registry.example/fleetlayer/control@sha256:3333333333333333333333333333333333333333333333333333333333333333
    tools: registry.example/fleetlayer/cells@sha256:4444444444444444444444444444444444444444444444444444444444444444
replica:
  endpoint: https://s3.example
  bucket: "cells-{cell}"
network:
  ingress_namespaces: [ingress]
  egress:
    - cidr: 0.0.0.0/0
      except: [10.0.0.0/8]
      ports: [443]
"#;

    #[test]
    fn sample_checks() {
        sample().check().unwrap();
    }

    #[test]
    fn tags_are_refused() {
        let mut c = sample();
        c.releases[0].control = "registry.example/fleetlayer/control:0.5.0".into();
        let e = c.check().unwrap_err().to_string();
        assert!(e.contains("isn't named by digest"), "{e}");
    }

    #[test]
    fn a_shared_bucket_needs_a_prefix_per_cell() {
        let mut c = sample();
        c.replica.bucket = "cells".into();
        c.check().unwrap();
        assert_eq!(c.prefix("acme"), "acme/");
        c.replica.prefix = "all/".into();
        assert!(c.check().unwrap_err().to_string().contains("{cell}"));
        c.replica.prefix = "../{cell}/".into();
        assert!(c.check().is_err());
    }

    #[test]
    fn a_namespace_a_cell_could_map_onto_is_refused() {
        let mut c = sample();
        c.network.ingress_namespaces.push("cell-ingress".into());
        assert!(c.check().unwrap_err().to_string().contains("only cells' namespaces"));
    }

    #[test]
    fn cell_names() {
        check_cell_name("acme-1").unwrap();
        for bad in ["", "Acme", "-a", "a-", "a_b", "xn--80ak6aa92e", "a--b", "hooks", "dash", "www", "mta-sts", &"a".repeat(59)] {
            assert!(check_cell_name(bad).is_err(), "{bad}");
        }
        check_cell_name(&"a".repeat(58)).unwrap();
    }
}
