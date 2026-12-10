//! Which events become emails, and the email for each.
//!
//! - Only the control plane's own `security` events (`source` "fleetlayer security"), of a kind with a template.
//! - A sign-in only from a device or network not seen for that person before (`seen.json`): the first one heard for a
//!   person is remembered without an email, so starting the plugin doesn't mail everyone.
//! - Sign-out only when it was everywhere.
//! - One email per person and kind a minute: more in the same minute are folded away (logged, never sent).
//! - No address (`email` null): nothing is sent, and the plugin says so once per person.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::outbox::Mail;

pub const CHANNEL: &str = "security";
pub const SOURCE: &str = "fleetlayer security";
/// How many devices and networks are remembered per person.
const SEEN_MAX: usize = 50;

/// What became of an event.
#[derive(Debug, PartialEq)]
pub enum Taken {
    Queue(Box<Mail>),
    Skip(&'static str),
    NoAddress(String),
}

pub struct Engine {
    pub templates_dir: Option<PathBuf>,
    pub manage_url: String,
    seen_path: PathBuf,
    seen: BTreeMap<String, Vec<String>>,
    /// (person, kind) → the minute its last email was queued.
    last: HashMap<(String, String), i64>,
    told_no_address: HashSet<String>,
}

/// The network a sign-in came from, coarse enough that a phone moving between cells on one network isn't "new": an
/// IPv4 address's /24, an IPv6 address's /48.
pub fn network(ip: &str) -> Option<String> {
    match ip.parse::<std::net::IpAddr>().ok()? {
        std::net::IpAddr::V4(a) => {
            let o = a.octets();
            Some(format!("{}.{}.{}.0/24", o[0], o[1], o[2]))
        }
        std::net::IpAddr::V6(a) => {
            let s = a.segments();
            Some(format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2]))
        }
    }
}

impl Engine {
    pub fn open(state_dir: &Path, templates_dir: Option<PathBuf>, manage_url: String) -> Engine {
        let seen_path = state_dir.join("seen.json");
        let seen = std::fs::read(&seen_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Engine { templates_dir, manage_url, seen_path, seen, last: HashMap::new(), told_no_address: HashSet::new() }
    }

    fn save_seen(&self) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = self.seen_path.with_extension("tmp");
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(serde_json::to_string(&self.seen).unwrap_or_default().as_bytes()))
            .and_then(|_| std::fs::rename(&tmp, &self.seen_path));
        if let Err(e) = written {
            tracing::warn!("keeping the devices seen: {e}");
        }
    }

    /// Whether this sign-in's device and network are new for the person (remembering them either way). The first one
    /// heard for a person isn't new.
    fn new_place(&mut self, handle: &str, body: &Value) -> bool {
        let device = body["device"].as_str().unwrap_or("an unknown device");
        let net = body["ip"].as_str().and_then(network).unwrap_or_else(|| "an unknown network".into());
        let place = format!("{device} | {net}");
        let first = !self.seen.contains_key(handle);
        let list = self.seen.entry(handle.to_string()).or_default();
        let new = !list.contains(&place);
        if new {
            list.push(place);
            if list.len() > SEEN_MAX {
                list.remove(0);
            }
            self.save_seen();
        }
        new && !first
    }

    /// The email for one delivered event (`{id, event, source}`), if it makes one.
    pub fn take(&mut self, id: i64, event: &Value, source: &str, now_ms: i64) -> Result<Taken, String> {
        if source != SOURCE || event["channel"] != CHANNEL {
            return Ok(Taken::Skip("not the control plane's security event"));
        }
        let kind = event["kind"].as_str().unwrap_or_default();
        if !crate::templates::kinds().any(|k| k == kind) {
            return Ok(Taken::Skip("a kind that sends no email"));
        }
        let body = &event["body"];
        let Some(handle) = body["handle"].as_str().filter(|h| !h.is_empty()) else {
            return Ok(Taken::Skip("names no person"));
        };
        if kind == "signin.signed_out" && body["detail"] != "everywhere" {
            return Ok(Taken::Skip("a sign-out of one browser"));
        }
        if kind == "signin.signed_in" && !self.new_place(handle, body) {
            return Ok(Taken::Skip("a sign-in from a device and network seen before"));
        }
        let Some(to) = body["email"].as_str().filter(|e| e.contains('@')) else {
            if self.told_no_address.insert(handle.to_string()) {
                return Ok(Taken::NoAddress(handle.to_string()));
            }
            return Ok(Taken::Skip("no address"));
        };
        let minute = now_ms / 60_000;
        let key = (handle.to_string(), kind.to_string());
        if self.last.get(&key) == Some(&minute) {
            return Ok(Taken::Skip("another of its kind for this person this minute"));
        }
        let at = event["at"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
        let when =
            at.map_or_else(|| "just now".to_string(), |t| format!("on {}", t.strftime("%-d %B %Y at %H:%M UTC")));
        let mut vars = body.clone();
        vars["when"] = json!(when);
        vars["manage_url"] = json!(self.manage_url);
        let Some(r) = crate::templates::render(self.templates_dir.as_deref(), kind, &vars)? else {
            return Ok(Taken::Skip("a kind that sends no email"));
        };
        self.last.insert(key, minute);
        Ok(Taken::Queue(Box::new(Mail {
            key: format!("{id}-{kind}"),
            kind: kind.to_string(),
            to: to.to_string(),
            subject: r.subject,
            text: r.text,
            html: r.html,
            queued_at: now_ms,
            tries: 0,
            next_at: now_ms,
            last_error: None,
            people: None,
            inline: vec![],
        })))
    }
}

/// Addresses that bounced for good or complained, by the SHA-256 of the lower-cased address (`suppressed.json`, never
/// the address). Security email still goes to them, since it can't be turned off, but nothing else will, and the
/// operator hears of each once.
pub struct Suppressed {
    path: PathBuf,
    pub hashes: BTreeMap<String, String>,
}

pub fn address_sha(address: &str) -> String {
    use sha2::Digest;
    let a = address.trim().to_lowercase();
    sha2::Sha256::digest(a.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

impl Suppressed {
    pub fn open(state_dir: &Path) -> Suppressed {
        let path = state_dir.join("suppressed.json");
        let hashes = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Suppressed { path, hashes }
    }

    /// Take one event from the bounces channel: true when it newly suppresses an address.
    pub fn take(&mut self, event: &Value) -> bool {
        let kind = event["kind"].as_str().unwrap_or_default();
        let body = &event["body"];
        let hard = (kind == "postmark.bounce" && body["hard"] == true) || kind == "postmark.spam_complaint";
        let Some(sha) = body["addressSha256"].as_str().filter(|s| s.len() == 64) else { return false };
        if !hard || self.hashes.contains_key(sha) {
            return false;
        }
        let why = if kind == "postmark.spam_complaint" { "a spam complaint" } else { "a hard bounce" };
        self.hashes.insert(sha.to_string(), why.to_string());
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = self.path.with_extension("tmp");
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(serde_json::to_string(&self.hashes).unwrap_or_default().as_bytes()))
            .and_then(|_| std::fs::rename(&tmp, &self.path));
        if let Err(e) = written {
            tracing::warn!("keeping the suppressed addresses: {e}");
        }
        true
    }

    pub fn has(&self, address: &str) -> bool {
        self.hashes.contains_key(&address_sha(address))
    }
}
