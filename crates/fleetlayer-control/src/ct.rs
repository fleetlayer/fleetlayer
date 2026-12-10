//! Watching Certificate Transparency for this control plane's relay name (sc-12234, docs/relay.md). Through the relay,
//! browsers trust any publicly valid certificate for `<label>.fleetlayer.link`, and whoever runs the relay controls that
//! name: the phone app pins the plane's key (sc-11359), browsers can't. So the plane watches the CT logs, where Chrome
//! and Safari require every certificate they accept to appear, for certificates covering its name (wildcards and
//! precertificates included), and any whose key isn't its own makes `/healthz` degraded, for its owner to see.
//!
//! The plane watches its own name rather than the relay watching every name: a monitor the relay's operator ran couldn't
//! catch the operator. It asks Cert Spotter's free API (no account, nothing secret) every few hours; that tells SSLMate
//! this plane's address goes with its name, so `tls.ct_watch: false` turns it off.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

/// Cert Spotter's API (SSLMate). crt.sh answers the same question, should its free use change.
pub const CERT_SPOTTER: &str = "https://api.certspotter.com";
/// How often it asks: a few queries a day, well inside the free allowance.
const EVERY: Duration = Duration::from_secs(4 * 3600);
/// No successful check for this long: a warning, so a watcher that stopped working is noticed.
const STALE_SECS: i64 = 86_400;
/// CAs date a certificate's start up to an hour or so early: one starting this long before the floor is older than it.
const BACKDATE_SECS: i64 = 2 * 3600;

static WATCH: OnceLock<Mutex<Watch>> = OnceLock::new();

/// What's kept in `ct-watch.json` in the TLS keys' directory.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// Cert Spotter's cursor: issuances after this one are new.
    after: Option<String>,
    /// Certificates for the name whose key isn't this plane's, until they expire.
    #[serde(default)]
    foreign: Vec<Foreign>,
    /// The last check that got an answer.
    last_ok: Option<i64>,
    /// The floor, kept from the first start: a move gives the relay key a new file time, which mustn't raise it.
    #[serde(default)]
    floor: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Foreign {
    id: String,
    names: Vec<String>,
    /// Its key's SHA-256, as a pin.
    key: String,
    not_after: i64,
}

#[derive(Debug, Deserialize)]
struct Issuance {
    id: String,
    #[serde(default)]
    dns_names: Vec<String>,
    pubkey_sha256: String,
    not_before: String,
    not_after: String,
}

#[derive(Clone)]
pub struct Watch {
    pub name: String,
    pub api: String,
    file: PathBuf,
    /// Certificates starting before this are older than the plane's name (its relay key's creation) and aren't judged.
    floor: i64,
    started: i64,
    state: State,
}

impl Watch {
    /// The watch for `name`, its state in `dir`, from `floor` on (when the name was claimed).
    pub fn new(name: &str, api: &str, dir: &Path, floor: i64, now: i64) -> Watch {
        let file = dir.join("ct-watch.json");
        let mut state: State =
            std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // Only ever lowered: the earliest floor seen is the safest.
        let floor = state.floor.map_or(floor, |kept| kept.min(floor));
        state.floor = Some(floor);
        let watch = Watch {
            name: name.to_owned(),
            api: api.trim_end_matches('/').to_owned(),
            file,
            floor,
            started: now,
            state,
        };
        // Kept at once, before any check, so a move straight after starting carries it.
        if let Err(e) = watch.save() {
            tracing::warn!(error = %e, "ct: couldn't save the watch's state");
        }
        watch
    }

    /// Reads every issuance since the cursor, judges each against `pins`, and saves the cursor and what it found.
    pub async fn check(&mut self, http: &reqwest::Client, pins: &[String], now: i64) -> anyhow::Result<()> {
        loop {
            let mut url = format!(
                "{}/v1/issuances?domain={}&include_subdomains=false&match_wildcards=true&expand=dns_names",
                self.api, self.name
            );
            if let Some(after) = &self.state.after {
                url.push_str(&format!("&after={after}"));
            }
            let res = http.get(&url).send().await?;
            let status = res.status();
            let body = res.text().await?;
            anyhow::ensure!(status.is_success(), "Cert Spotter answered {status}: {}", body.trim());
            let page: Vec<Issuance> = serde_json::from_str(&body)?;
            let Some(last) = page.last() else { break };
            self.state.after = Some(last.id.clone());
            for i in &page {
                self.judge(i, pins);
            }
        }
        self.state.foreign.retain(|f| f.not_after > now);
        self.state.last_ok = Some(now);
        self.save()
    }

    fn save(&self) -> anyhow::Result<()> {
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.state)?)?;
        std::fs::rename(&tmp, &self.file)?;
        Ok(())
    }

    fn judge(&mut self, i: &Issuance, pins: &[String]) {
        let Ok(bytes) = hex::decode(&i.pubkey_sha256) else { return };
        let key = URL_SAFE_NO_PAD.encode(bytes);
        let not_before = time(&i.not_before);
        if pins.contains(&key) || not_before < self.floor - BACKDATE_SECS {
            return;
        }
        tracing::warn!(id = i.id, names = ?i.dns_names, key, "ct: a certificate for this control plane's name has a key that isn't its own");
        if !self.state.foreign.iter().any(|f| f.id == i.id) {
            self.state.foreign.push(Foreign {
                id: i.id.clone(),
                names: i.dns_names.clone(),
                key,
                not_after: time(&i.not_after),
            });
        }
    }

    /// `/healthz`'s view: (degraded, warnings).
    pub fn health(&self, now: i64) -> (Vec<String>, Vec<String>) {
        let degraded = self
            .state
            .foreign
            .iter()
            .filter(|f| f.not_after > now)
            .map(|f| {
                format!(
                    "ct: a certificate for {} ({}) was issued to a key that isn't this control plane's: someone may be \
                     able to pose as it to browsers. Cert Spotter issuance {}",
                    self.name,
                    f.names.join(", "),
                    f.id
                )
            })
            .collect();
        let since = self.state.last_ok.unwrap_or(self.started);
        let warnings = if now - since >= STALE_SECS {
            vec![format!(
                "ct: no answer from the Certificate Transparency check for {} hours, so a certificate for {} issued to \
                 someone else wouldn't be noticed",
                (now - since) / 3600,
                self.name
            )]
        } else {
            vec![]
        };
        (degraded, warnings)
    }
}

fn time(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().map(|t| t.as_second()).unwrap_or(0)
}

/// When the relay key in `dir` was made: when the name was claimed, so no certificate for it can be older.
pub fn floor(relay_key: &Path) -> i64 {
    std::fs::metadata(relay_key)
        .and_then(|m| m.created().or_else(|_| m.modified()))
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Starts watching `name`, every few hours, judging against the plane's pin (`pins`, empty until it has a certificate).
pub fn start(name: String, dir: &Path, floor: i64, pins: fn() -> Vec<String>) {
    let now = jiff::Timestamp::now().as_second();
    let _ = WATCH.set(Mutex::new(Watch::new(&name, CERT_SPOTTER, dir, floor, now)));
    tracing::info!(name, "ct: watching Certificate Transparency for this control plane's name");
    tokio::spawn(async move {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap_or_default();
        loop {
            let pins = pins();
            if pins.is_empty() {
                // No certificate yet: nothing to compare with. Soon after it comes, the first check.
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            let Some(lock) = WATCH.get() else { return };
            // The check runs on a copy, so /healthz never waits on the network.
            let mut watch = lock.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match watch.check(&http, &pins, jiff::Timestamp::now().as_second()).await {
                Ok(()) => lock.lock().unwrap_or_else(|e| e.into_inner()).state = watch.state,
                Err(e) => tracing::warn!(error = %e, "ct: the Certificate Transparency check failed"),
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// `/healthz`'s view, empty when nothing is watched.
pub fn health(now: i64) -> (Vec<String>, Vec<String>) {
    WATCH.get().map_or((vec![], vec![]), |w| w.lock().unwrap_or_else(|e| e.into_inner()).health(now))
}

#[cfg(test)]
#[path = "ct_tests.rs"]
mod tests;
