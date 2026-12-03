//! The plugin's config: its section in `node.yaml` (the plugin's `config:`), checked when the node starts it.
//!
//! ```yaml
//! config:
//!   from: "Fleetlayer <fleet@example.com>"
//!   provider: smtp                      # or postmark
//!   smtp: {host: smtp.gmail.com, port: 587, username: me@gmail.com, password_file: ~/.config/fleetlayer/mail-password}
//!   postmark: {token_file: ~/.config/fleetlayer/postmark-token, stream: outbound}
//!   manage_url: https://signin.example.com/   # where "wasn't you?" sends people: the sign-in service
//!   templates_dir: ~/.config/fleetlayer/mail-templates   # optional: files here replace the built-in ones
//!   state_dir: ~/.local/state/fleetlayer/mail            # optional
//!   tell_people: true                     # optional: email shares and mentions too, as each person chose
//!   settings_url: https://dashboard.example.com/access   # optional: where people choose how they're told
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub from: String,
    pub provider: ProviderKind,
    #[serde(default)]
    pub smtp: Option<SmtpSection>,
    #[serde(default)]
    pub postmark: Option<PostmarkSection>,
    #[serde(default)]
    pub resend: Option<ResendSection>,
    #[serde(default)]
    pub ses: Option<SesSection>,
    pub manage_url: String,
    #[serde(default)]
    pub templates_dir: Option<PathBuf>,
    #[serde(default)]
    pub state_dir: Option<PathBuf>,
    /// The channel a Postmark webhook endpoint (reader `postmark`) publishes bounces and complaints on.
    #[serde(default)]
    pub bounces_channel: Option<String>,
    /// Email people of shares and mentions too (the `people` channel), as each person chose (sc-8618).
    #[serde(default)]
    pub tell_people: bool,
    /// Where a person changes how they're told (the dashboard's Access page): the last line of those emails.
    #[serde(default)]
    pub settings_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Smtp,
    Postmark,
    Resend,
    Ses,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpSection {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// `starttls` (port 587, the default) or `tls` (port 465). Never plain text.
    #[serde(default)]
    pub tls: SmtpTls,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password_file: Option<PathBuf>,
}

fn default_port() -> u16 {
    587
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmtpTls {
    #[default]
    Starttls,
    Tls,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostmarkSection {
    pub token_file: PathBuf,
    #[serde(default = "default_stream")]
    pub stream: String,
}

fn default_stream() -> String {
    "outbound".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResendSection {
    pub api_key_file: PathBuf,
}

/// Amazon SES's v2 API, with an IAM user's access key (one allowed only ses:SendEmail).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SesSection {
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key_file: PathBuf,
    /// A configuration set, for SES's own bounce and complaint events.
    #[serde(default)]
    pub configuration_set: Option<String>,
}

/// The config with paths expanded and checked: what the plugin runs with.
#[derive(Debug, Clone)]
pub struct Config {
    pub section: Section,
    pub state_dir: PathBuf,
    pub templates_dir: Option<PathBuf>,
}

pub fn expand(home: &Path, p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p.to_path_buf(),
    }
}

impl Config {
    pub fn from_section(home: &Path, mut s: Section) -> Result<Config, String> {
        if s.from.parse::<lettre::message::Mailbox>().is_err() {
            return Err(format!(
                "from: {:?} isn't an address (\"Name <me@example.com>\" or \"me@example.com\")",
                s.from
            ));
        }
        if !(s.manage_url.starts_with("https://") || s.manage_url.starts_with("http://localhost")) {
            return Err("manage_url: the sign-in service's https:// address".into());
        }
        if let Some(u) = &s.settings_url
            && crate::people::https_link(u).is_none()
        {
            return Err("settings_url: the dashboard's https:// address, where people choose how they're told".into());
        }
        match s.provider {
            ProviderKind::Smtp => {
                let smtp = s.smtp.as_mut().ok_or("provider smtp needs smtp: {host, port, username, password_file}")?;
                if smtp.host.is_empty() {
                    return Err("smtp.host is empty".into());
                }
                if smtp.username.is_some() != smtp.password_file.is_some() {
                    return Err("smtp: username and password_file go together".into());
                }
                if let Some(p) = &smtp.password_file {
                    smtp.password_file = Some(expand(home, p));
                }
            }
            ProviderKind::Postmark => {
                let pm = s.postmark.as_mut().ok_or("provider postmark needs postmark: {token_file}")?;
                pm.token_file = expand(home, &pm.token_file);
            }
            ProviderKind::Resend => {
                let r = s.resend.as_mut().ok_or("provider resend needs resend: {api_key_file}")?;
                r.api_key_file = expand(home, &r.api_key_file);
            }
            ProviderKind::Ses => {
                let r =
                    s.ses.as_mut().ok_or("provider ses needs ses: {region, access_key_id, secret_access_key_file}")?;
                if r.region.is_empty()
                    || !r.region.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    return Err("ses.region: an AWS region like eu-west-1".into());
                }
                r.secret_access_key_file = expand(home, &r.secret_access_key_file);
            }
        }
        let state_dir =
            s.state_dir.as_deref().map_or_else(|| home.join(".local/state/fleetlayer/mail"), |p| expand(home, p));
        let templates_dir = s.templates_dir.as_deref().map(|p| expand(home, p));
        Ok(Config { section: s, state_dir, templates_dir })
    }
}

/// Read a secret from a file only this Unix user may read (as the Slack and Matrix plugins do): the provider's password
/// or token, written there by the 1Password plugin, OpenBao or by hand. Never in node.yaml itself.
pub fn secret(path: &Path) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.mode() & 0o077 != 0 {
        return Err(format!("{} can be read by others: chmod 600 it", path.display()));
    }
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = s.trim().to_string();
    if s.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    Ok(s)
}
