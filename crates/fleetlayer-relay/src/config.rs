//! The relay's settings, one YAML file.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where connections arrive (port 443 of every name, through a TCP load balancer or straight).
    #[serde(default = "default_listen")]
    pub listen: String,
    /// The relay's own name (`fleetlayer.link`): it answers its API there, with a certificate of its own. Every
    /// control plane's name is one label under it (`k7m2qx4fpa.fleetlayer.link`).
    pub name: String,
    /// The relay's only state: the names' database and its own TLS key and ACME account (`tls/`, private to it).
    pub dir: PathBuf,
    /// The ACME directory for its own certificate (Let's Encrypt's by default).
    #[serde(default)]
    pub acme_directory: Option<String>,
    /// A CA root to trust for the ACME server, for a test CA.
    #[serde(default)]
    pub acme_root: Option<PathBuf>,
    /// Every connection starts with a PROXY protocol header (v1 or v2) from the load balancer, carrying the
    /// client's address. Turn it on only when nothing but the load balancer can reach `listen`.
    #[serde(default)]
    pub proxy_protocol: bool,
    #[serde(default)]
    pub limits: Limits,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// New names one address may claim a day.
    pub names_per_address_per_day: u32,
    /// New names the whole relay gives out in any 7 days. Each new name gets its own certificate, and Let's Encrypt
    /// issues 50 a week under one registered domain, the relay's own certificate among them (renewals don't count).
    /// Past this, claims are refused until older names leave the 7 days; raise it once Let's Encrypt raises the limit.
    pub names_per_week: u32,
    /// A name nobody has connected for this many days is released: at least 7, since the week's cap counts names.
    pub idle_days: u32,
    /// Connections open at once through one name: well above one client's share, so it takes many clients to reach.
    pub streams_per_name: usize,
    /// New connections a second through one name (a burst of as many is allowed).
    pub connections_per_second: u32,
    /// Bytes a calendar month through one name, both ways. Past it the relay warns and `/healthz` lists the name; it
    /// refuses nothing, since many clients together would otherwise cut its owner off for the month.
    pub bytes_per_month: u64,
    /// Seconds a control plane has to answer a new connection (open its side) before the client is dropped.
    pub open_timeout_secs: u64,
    /// One client's share of a name (an IPv4 address or an IPv6 /56): connections open at once, new connections a
    /// second and bytes a month. A stranger who knows a name uses up only their own share, never its owner's.
    pub client_streams_per_name: usize,
    pub client_connections_per_second: u32,
    pub client_bytes_per_month: u64,
    /// Connections one client may have in their handshake (PROXY header and ClientHello) at once.
    pub handshakes_per_client: u32,
    /// Seconds a connection to the relay's own API may pass no bytes either way before it's closed. The tunnel's
    /// pings (every 30 seconds) keep it open.
    pub api_idle_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            names_per_address_per_day: 5,
            names_per_week: 45,
            idle_days: 90,
            streams_per_name: 1024,
            connections_per_second: 100,
            bytes_per_month: 100 << 30,
            open_timeout_secs: 10,
            client_streams_per_name: 32,
            client_connections_per_second: 5,
            client_bytes_per_month: 10 << 30,
            handshakes_per_client: 16,
            api_idle_secs: 300,
        }
    }
}

fn default_listen() -> String {
    "0.0.0.0:8443".to_owned()
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        let mut c: Config = yaml_serde::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        c.name = fleetlayer_tls::normalise(&c.name)?;
        // The week's cap counts the names in the database: one released within the week would be a certificate
        // issued but no longer counted.
        anyhow::ensure!(
            c.limits.idle_days >= 7,
            "{}: limits.idle_days must be at least 7, or names_per_week would miss names released within the week",
            path.display()
        );
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_days_under_a_week_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relay.yaml");
        let write = |idle: u32| {
            let yaml = format!("name: relay.example.com\ndir: /tmp/relay\nlimits:\n  idle_days: {idle}\n");
            std::fs::write(&path, yaml).unwrap();
        };
        write(6);
        assert!(Config::load(&path).unwrap_err().to_string().contains("at least 7"));
        write(7);
        Config::load(&path).unwrap();
    }
}
