//! Confirmed phones and Macs at the control plane (sc-11235, `fleetlayer_plane::attestation`): the apps this plane's
//! deployer pins, and Google's Android revocation list, kept fresh. With them the plane works out its own view of
//! which devices on a chain are confirmed; every device works it out again for itself, so the plane's view only
//! informs.
//!
//! - **Pins** come from `attestation:` in control.yaml (the release App IDs and Android signing digests), never from
//!   the public repository, beside the platform roots pinned in the code.
//! - **The revocation list** is fetched every [`FETCH_EVERY`] and at start, over HTTPS with a [`MAX_BYTES`] cap and a
//!   [`TIMEOUT`], read strictly. The last good list is kept in the state folder ([`FILE`]), so a restart starts with
//!   it. A fetch fails, keeping the old list, when the new one is empty, has no Last-Modified or one ahead of the
//!   clock, was published before the kept one (no rollback), or holds fewer than half its entries
//!   (`Revocations::replaces`). The list isn't signed, so HTTPS is its only integrity: plain HTTP is refused, redirects
//!   included. A key that
//!   leaves the list is written to the audit log: Google rarely un-revokes one.
//! - **Outage:** the plane uses its last good list for up to [`PAUSE_AFTER`] after it was fetched, then confirms
//!   nothing Android, and says so in each device's reason ("Android confirmations paused: …"). It never fails open.
//!   Devices keep the verifier's own seven days.
//! - **Health:** `/healthz` is degraded when the last good fetch is older than [`STALE_AFTER`] (or none has worked
//!   yet), about 42 hours before Android confirmations pause, with why the last fetch was refused. Only a plane that
//!   pins an Android app fetches the list, and only it reports on it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fleetlayer_plane::attestation::{self, AndroidApp, AppleApp, Confirmation, Pins, Revocations};
use fleetlayer_plane::chain::{self, Link};
use serde::Deserialize;
use serde_json::json;

use crate::App;
use crate::db::DEFAULT_TENANT;

/// How often the list is fetched: four times inside the day Google's Cache-Control allows.
pub const FETCH_EVERY: Duration = Duration::from_secs(6 * 3600);
/// How old the plane's list may be before it confirms nothing Android.
pub const PAUSE_AFTER: i64 = 72 * 3600;
/// How old the last good fetch may be before `/healthz` says so.
pub const STALE_AFTER: i64 = 30 * 3600;
/// The largest list taken (Google's was 189 KB on 9 Dec 2026).
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
/// How long one fetch may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Google's list.
pub const GOOGLE: &str = "https://android.googleapis.com/attestation/status";
/// The kept list, in the state folder beside the database.
pub const FILE: &str = "android-status.json";

/// `attestation:` in control.yaml, as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsFile {
    #[serde(default)]
    apple_apps: Vec<AppleApp>,
    #[serde(default)]
    android_apps: Vec<AndroidApp>,
    status_url: Option<String>,
}

/// `attestation:`, checked: the pins (the roots in the code, the apps from the file) and where the list comes from.
#[derive(Debug, Clone)]
pub struct Settings {
    pub pins: Pins,
    pub status_url: String,
}

impl SettingsFile {
    pub fn checked(self) -> anyhow::Result<Settings> {
        anyhow::ensure!(
            !self.apple_apps.is_empty() || !self.android_apps.is_empty(),
            "attestation: pin at least one app (apple_apps or android_apps)"
        );
        for a in &self.apple_apps {
            let ok = a.app_id.split_once('.').is_some_and(|(team, bundle)| {
                team.len() == 10
                    && team.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    && !bundle.is_empty()
            });
            anyhow::ensure!(ok, "attestation: {:?} isn't an App ID (<10-character team ID>.<bundle ID>)", a.app_id);
            anyhow::ensure!(
                matches!(a.kind, chain::Kind::Phone | chain::Kind::Mac),
                "attestation: an Apple app is for a phone or a mac"
            );
        }
        for a in &self.android_apps {
            anyhow::ensure!(!a.package.is_empty(), "attestation: an Android app needs its package");
            anyhow::ensure!(
                !a.digests.is_empty(),
                "attestation: {} needs its signing certificates' digests",
                a.package
            );
            for d in &a.digests {
                anyhow::ensure!(
                    d.len() == 64 && d.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "attestation: {d:?} isn't a SHA-256 digest in lowercase hex"
                );
            }
        }
        let status_url = self.status_url.unwrap_or_else(|| GOOGLE.into());
        anyhow::ensure!(status_url.starts_with("https://"), "attestation: status_url is an https:// address");
        let mut pins = Pins::production();
        pins.apple_apps = self.apple_apps;
        pins.android_apps = self.android_apps;
        Ok(Settings { pins, status_url })
    }
}

/// The list kept, with when Google published it.
#[derive(Debug, Clone)]
struct Kept {
    list: Revocations,
    published: i64,
}

/// The plane's pins and revocation list: one per process ([`lists`]), or one per test.
#[derive(Default)]
pub struct Lists {
    settings: Option<Settings>,
    file: Option<PathBuf>,
    kept: Mutex<Option<Kept>>,
    /// Why the last fetch failed, while no later one has worked.
    refused: Mutex<Option<String>>,
    /// The tests' client, which also speaks plain HTTP to a local server: None everywhere else.
    plain: Option<reqwest::Client>,
}

static LISTS: std::sync::OnceLock<Lists> = std::sync::OnceLock::new();

/// The process's [`Lists`]: what [`configure`] set, or none.
pub fn lists() -> &'static Lists {
    LISTS.get_or_init(Lists::default)
}

/// `attestation` in control.yaml, once at start, with the state folder the list is kept in.
pub fn configure(settings: Option<Settings>, dir: Option<&Path>) {
    let _ = LISTS.set(Lists::new(settings, dir));
}

#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeptFile {
    fetched_at: i64,
    published_at: i64,
    list: String,
}

impl Lists {
    /// With the list kept in `dir` from an earlier run, when there is one that reads.
    pub fn new(settings: Option<Settings>, dir: Option<&Path>) -> Lists {
        let file = dir.map(|d| d.join(FILE));
        let kept = file.as_deref().and_then(|f| match std::fs::read_to_string(f) {
            Ok(text) => match serde_json::from_str::<KeptFile>(&text)
                .map_err(|e| e.to_string())
                .and_then(|k| Ok(Kept { list: Revocations::from_google(&k.list, k.fetched_at)?, published: k.published_at }))
            {
                Ok(k) => Some(k),
                Err(e) => {
                    tracing::warn!(file = %f.display(), "the kept Android revocation list doesn't read, so it's fetched again: {e}");
                    None
                }
            },
            Err(_) => None,
        });
        Lists { settings, file, kept: Mutex::new(kept), refused: Mutex::new(None), plain: None }
    }

    /// The same, fetching over plain HTTP too: only for tests against a local server.
    #[cfg(test)]
    fn plain_http(mut self) -> Lists {
        self.plain = Some(client(false));
        self
    }

    fn client(&self) -> &reqwest::Client {
        self.plain.as_ref().unwrap_or_else(|| https_client())
    }

    /// Whether this plane fetches the list: it pins an Android app.
    pub fn fetches(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| !s.pins.android_apps.is_empty())
    }

    /// The list to check with: the kept one, which counts for nothing after [`PAUSE_AFTER`].
    pub fn revocations(&self) -> Option<Revocations> {
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.as_ref().map(|k| k.list.clone().max_age(PAUSE_AFTER))
    }

    /// The plane's view of which live devices on a chain are confirmed, at `now`: None when no app is pinned here.
    pub fn confirmations(&self, links: &[Link], state: &chain::State, now: i64) -> Option<Vec<Confirmation>> {
        let s = self.settings.as_ref()?;
        Some(attestation::of_chain(links, state, &s.pins, self.revocations().as_ref(), now))
    }

    /// Fetch the list once at `now` and keep it if it may replace the kept one. A key that left it goes in the audit
    /// log.
    pub async fn fetch(&self, app: &App, now: i64) -> Result<(), String> {
        let Some(s) = self.settings.as_ref().filter(|_| self.fetches()) else { return Ok(()) };
        let r = self.take(app, &s.status_url, now).await;
        *self.refused.lock().unwrap_or_else(|e| e.into_inner()) = r.as_ref().err().cloned();
        if let Err(e) = &r {
            tracing::warn!("Google's Android revocation list: the fetch failed, so the kept one stays: {e}");
        }
        r
    }

    async fn take(&self, app: &App, url: &str, now: i64) -> Result<(), String> {
        let (body, published) = get(self.client(), url).await?;
        let text = String::from_utf8(body).map_err(|_| "the list isn't UTF-8".to_string())?;
        let list = Revocations::from_google(&text, now)?;
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let gone =
            list.replaces(published, kept.as_ref().map(|k| (&k.list, k.published)), now).map_err(|e| e.to_string())?;
        let published = published.expect("replaces refuses an undated list");
        if let Some(f) = &self.file {
            let k = KeptFile { fetched_at: now, published_at: published, list: text };
            write_atomically(f, &serde_json::to_vec(&k).map_err(|e| e.to_string())?)
                .map_err(|e| format!("couldn't keep the list in {}: {e}", f.display()))?;
        }
        *self.kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(Kept { list, published });
        for serial in gone {
            let entry = crate::audit::Entry {
                decision: "changed".into(),
                subject: "google".into(),
                verb: "attestation.unrevoked".into(),
                target: format!("serial:{serial}"),
                reason: "an Android attestation certificate left Google's revocation list".into(),
            };
            if let Err(e) = app.audit.record(&app.db, DEFAULT_TENANT, entry).await {
                tracing::warn!(
                    "Google's Android revocation list: serial {serial} left it, and the audit entry wasn't written: {e}"
                );
            }
        }
        Ok(())
    }

    /// What `/healthz` reports at `now`: a list not fetched within [`STALE_AFTER`], and why the last fetch failed.
    pub fn problems(&self, now: i64) -> Vec<String> {
        if !self.fetches() {
            return vec![];
        }
        let refused = self.refused.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let why = refused.map_or_else(String::new, |r| format!(" The last fetch failed: {r}."));
        let fetched = self.kept.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|k| k.list.fetched_at());
        match fetched {
            None => vec![format!(
                "Google's Android revocation list hasn't been fetched yet, so no Android phone is confirmed here.{why}"
            )],
            Some(t) if now - t > STALE_AFTER => vec![format!(
                "Google's Android revocation list was last fetched {} hours ago; at {} hours Android confirmations \
                 pause.{why}",
                (now - t) / 3600,
                PAUSE_AFTER / 3600
            )],
            Some(_) => vec![],
        }
    }
}

/// Fetches the list every [`FETCH_EVERY`], from start, while this plane pins an Android app.
pub async fn run(app: Arc<App>) {
    let lists = lists();
    if !lists.fetches() {
        return;
    }
    loop {
        let _ = lists.fetch(&app, jiff::Timestamp::now().as_second()).await;
        tokio::time::sleep(FETCH_EVERY).await;
    }
}

/// The client for the list: HTTPS only, redirects included, since TLS is all that vouches for an unsigned list.
fn https_client() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| client(true))
}

fn client(https_only: bool) -> reqwest::Client {
    reqwest::Client::builder()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::limited(3))
        .connect_timeout(Duration::from_secs(10))
        .timeout(TIMEOUT)
        .user_agent("Fleetlayer attestation status")
        .build()
        .unwrap_or_default()
}

/// The list's body, refused past [`MAX_BYTES`] (read as it arrives), and its Last-Modified: when it was published.
async fn get(client: &reqwest::Client, url: &str) -> Result<(Vec<u8>, Option<i64>), String> {
    let failed = |e: reqwest::Error| format!("couldn't fetch {url}: {}", short(&e));
    let mut r = client.get(url).send().await.map_err(failed)?;
    if !r.status().is_success() {
        return Err(format!("{url} answered {}", r.status()));
    }
    let published = r.headers().get("last-modified").and_then(|v| v.to_str().ok()).and_then(http_date);
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err(format!("the list is larger than {} MiB", MAX_BYTES / 1024 / 1024));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((body, published))
}

/// An HTTP date (`Tue, 08 Dec 2026 18:48:00 GMT`) in seconds.
fn http_date(s: &str) -> Option<i64> {
    jiff::fmt::rfc2822::DateTimeParser::new().parse_timestamp(s).ok().map(|t| t.as_second())
}

/// The innermost reason a fetch failed.
fn short(e: &reqwest::Error) -> String {
    let mut s: &dyn std::error::Error = e;
    while let Some(next) = s.source() {
        s = next;
    }
    s.to_string()
}

/// Written whole or not at all: synced before it replaces the kept file.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// For the chain answers: the plane's view of each live device, `{"confirmations": […]}` merged in when apps are
/// pinned here.
pub fn add_confirmations(out: &mut serde_json::Value, links: &[Link], state: &chain::State) {
    if let Some(c) = lists().confirmations(links, state, jiff::Timestamp::now().as_second()) {
        out["confirmations"] = json!(c);
    }
}

#[cfg(test)]
#[path = "attestation_tests.rs"]
mod tests;
