//! The relay's settings, one YAML file. The apps it serves, their push keys' files and the rate limits live here, so
//! the public code names none of them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where to listen, `0.0.0.0:8080` by default.
    #[serde(default = "default_listen")]
    pub listen: String,
    /// The directory the registrations' database lives in: the relay's only state.
    pub state_dir: PathBuf,
    /// Behind a proxy: the header that carries the client's address, whose first entry the rate limits count by
    /// (`X-Forwarded-For`, or `CF-Connecting-IP` when only Cloudflare reaches the relay). Unset: the connection's.
    #[serde(default)]
    pub client_address_header: Option<String>,
    /// The apps whose phones may register, by bundle ID or Android application ID.
    pub apps: BTreeMap<String, App>,
    #[serde(default)]
    pub limits: Limits,
    /// The health check that sends a real push (`POST /v1/check`).
    #[serde(default)]
    pub check: Option<Check>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// What an iPhone shows when the app can't open a push (its key is gone, after a reinstall).
    pub fallback: Fallback,
    #[serde(default)]
    pub apns: Option<Apns>,
    #[serde(default)]
    pub fcm: Option<Fcm>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fallback {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Apns {
    pub team_id: String,
    pub key_id: String,
    /// The `.p8` key file from the Apple developer account.
    pub key_file: PathBuf,
    /// The topic, when it isn't the app's ID.
    #[serde(default)]
    pub topic: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fcm {
    /// The Firebase service account's JSON key file.
    pub service_account_file: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Pushes to one phone in a burst, then `per_handle_per_minute`.
    pub per_handle_burst: u32,
    pub per_handle_per_minute: u32,
    /// Registrations from one address in a burst, then `registrations_per_hour`.
    pub registrations_burst: u32,
    pub registrations_per_hour: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { per_handle_burst: 20, per_handle_per_minute: 60, registrations_burst: 10, registrations_per_hour: 30 }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// A file holding the token the uptime checker sends.
    pub token_file: PathBuf,
    /// Files holding the handles of test phones: each check sends each one a silent push.
    pub handle_files: Vec<PathBuf>,
}

fn default_listen() -> String {
    "0.0.0.0:8080".into()
}

impl Config {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        let c: Config = yaml_serde::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        if c.apps.is_empty() {
            anyhow::bail!("{}: no apps", path.display());
        }
        for (id, app) in &c.apps {
            if app.apns.is_none() && app.fcm.is_none() {
                anyhow::bail!("{}: app {id} has neither apns nor fcm", path.display());
            }
        }
        Ok(c)
    }
}
