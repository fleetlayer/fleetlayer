//! What a cloud provider does for the plugin: servers, snapshots, SSH keys and firewalls, each labelled so the plugin
//! only ever touches what it made. Hetzner in phase 1 (`crate::hetzner`) and `local` for tests (`crate::local`);
//! others are modules of this one plugin, sharing its state machine.

use std::collections::BTreeMap;

use async_trait::async_trait;
use jiff::Timestamp;

/// Labels on everything the plugin makes.
pub const FLEET_LABEL: &str = "fleetlayer.dev/fleet";
pub const MACHINE_LABEL: &str = "fleetlayer.dev/machine";
pub const PROFILE_LABEL: &str = "fleetlayer.dev/profile";

pub type Labels = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The type isn't available in that location now: try the next location.
    Unavailable,
    /// A project limit (cores, primary IPs, servers): raised only by hand in the provider's console. Not retried.
    Quota,
    RateLimited,
    /// The token was refused (revoked, or read-only).
    Auth,
    NotFound,
    /// The network or the provider failed: try again later.
    Transient,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        ProviderError { kind, message: message.into() }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

pub type Result<T> = std::result::Result<T, ProviderError>;

/// What a server type costs and where it can be ordered now.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeInfo {
    pub name: String,
    /// `x86` or `arm`.
    pub architecture: String,
    /// Locations where it can be ordered now, as the provider says (not its price list).
    pub available: Vec<String>,
    /// Gross hourly price by location, in `currency`.
    pub hourly: BTreeMap<String, f64>,
    pub currency: String,
    /// The extra hourly price of a public IPv4 address, if the provider charges one.
    pub ipv4_hourly: f64,
    /// What a snapshot costs per GB a month.
    pub snapshot_gb_month: f64,
}

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub name: String,
    pub server_type: String,
    pub location: String,
    /// An image name (`debian-13`) or a snapshot's ID.
    pub image: String,
    pub labels: Labels,
    /// cloud-init user data; none on a resume from a snapshot.
    pub user_data: Option<String>,
    pub ssh_key: Option<String>,
    pub firewall: Option<String>,
    pub ipv4: bool,
    pub ipv6: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerStatus {
    Starting,
    Running,
    Off,
    Deleting,
    Other,
}

#[derive(Debug, Clone)]
#[allow(dead_code, reason = "what the provider says, kept whole for logs and later use")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub status: ServerStatus,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    pub labels: Labels,
    pub created: Option<Timestamp>,
    pub location: String,
    pub server_type: String,
    /// Bytes sent this billing period, and how many are included.
    pub outgoing_traffic: Option<u64>,
    pub included_traffic: Option<u64>,
}

impl Server {
    /// The address to reach it by: IPv4 when it has one.
    pub fn address(&self) -> Option<&str> {
        self.ipv4.as_deref().or(self.ipv6.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageStatus {
    Creating,
    Available,
    Other,
}

#[derive(Debug, Clone)]
#[allow(dead_code, reason = "what the provider says, kept whole for logs and later use")]
pub struct Image {
    pub id: String,
    pub status: ImageStatus,
    pub labels: Labels,
    pub size_gb: Option<f64>,
    pub created: Option<Timestamp>,
}

/// A thing the plugin made that isn't a server or an image: an SSH key, a firewall, a primary IP.
#[derive(Debug, Clone)]
#[allow(dead_code, reason = "what the provider says, kept whole for logs and later use")]
pub struct Resource {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub labels: Labels,
    /// For a primary IP: whether a server holds it.
    pub attached: bool,
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// The server type's price and where it can be ordered now.
    async fn server_type(&self, name: &str) -> Result<TypeInfo>;
    async fn create(&self, spec: &ServerSpec) -> Result<Server>;
    async fn get(&self, id: &str) -> Result<Option<Server>>;
    /// Servers carrying every one of `labels`.
    async fn servers(&self, labels: &Labels) -> Result<Vec<Server>>;
    async fn delete(&self, id: &str) -> Result<()>;
    async fn power_off(&self, id: &str) -> Result<()>;
    /// Start a snapshot of a server: the image, still `Creating`.
    async fn snapshot(&self, id: &str, description: &str, labels: &Labels) -> Result<Image>;
    async fn image(&self, id: &str) -> Result<Option<Image>>;
    async fn images(&self, labels: &Labels) -> Result<Vec<Image>>;
    async fn delete_image(&self, id: &str) -> Result<()>;
    /// The fleet's SSH key at the provider, made if missing: its ID.
    async fn ensure_ssh_key(&self, name: &str, public_key: &str, labels: &Labels) -> Result<String>;
    /// The fleet's firewall (inbound SSH and ICMP only), made if missing: its ID.
    async fn ensure_firewall(&self, name: &str, labels: &Labels) -> Result<String>;
    /// SSH keys, firewalls and primary IPs carrying `labels`, for the reconcile's list of leftovers.
    async fn resources(&self, labels: &Labels) -> Result<Vec<Resource>>;
    async fn delete_resource(&self, r: &Resource) -> Result<()>;
}

/// The labels every resource of this fleet carries.
pub fn fleet_labels(fleet: &str) -> Labels {
    Labels::from([(FLEET_LABEL.to_string(), fleet.to_string())])
}

/// The labels of one machine's resources.
pub fn machine_labels(fleet: &str, machine: &str, profile: &str) -> Labels {
    let mut l = fleet_labels(fleet);
    l.insert(MACHINE_LABEL.into(), machine.into());
    l.insert(PROFILE_LABEL.into(), profile.into());
    l
}
