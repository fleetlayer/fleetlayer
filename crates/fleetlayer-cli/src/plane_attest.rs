//! Which phones and Macs `fleetlayer plane chain show` counts as confirmed (sc-11235, `docs/device-chains.md`), worked
//! out on this machine, never taken from the control plane's word:
//!
//! - **The apps it trusts** are in [`FILE`] in the config folder (`{"appleApps": […], "androidApps": […]}`, as the
//!   control plane's `attestation:` names them), beside the platform roots pinned in the code. Without the file, no
//!   device is confirmed here, and `show` says why.
//! - **Google's revocation list**, when an Android app is trusted: fetched over HTTPS only when the copy kept in
//!   [`LIST`] is a day old, refused by the control plane's rules (`Revocations::replaces`: never empty, undated, dated
//!   ahead, older than the kept one or less than half its size), and trusted for seven days
//!   (`attestation::MAX_REVOCATION_AGE`). A fetch that fails keeps the old copy and says so.

use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use fleetlayer_plane::attestation::{self, AndroidApp, AppleApp, Confirmation, Pins, Revocations};
use fleetlayer_plane::chain::{self, Link};
use serde::{Deserialize, Serialize};

/// The apps this machine trusts, in the config folder.
pub const FILE: &str = "attestation.json";
/// This machine's copy of Google's revocation list, in the config folder.
pub const LIST: &str = "android-status.json";
/// Google's list.
pub const GOOGLE: &str = "https://android.googleapis.com/attestation/status";
/// How old the kept copy may be before `show` fetches it again: Google's Cache-Control allows a day.
const REFRESH: i64 = 24 * 3600;
/// The largest list taken.
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrustFile {
    #[serde(default)]
    apple_apps: Vec<AppleApp>,
    #[serde(default)]
    android_apps: Vec<AndroidApp>,
}

/// The pins from [`FILE`]: None when there's no file.
pub fn trusted(dir: &Path) -> anyhow::Result<Option<Pins>> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context(path.display().to_string()),
    };
    let f: TrustFile = serde_json::from_str(&text).with_context(|| path.display().to_string())?;
    let mut pins = Pins::production();
    pins.apple_apps = f.apple_apps;
    pins.android_apps = f.android_apps;
    Ok(Some(pins))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Kept {
    fetched_at: i64,
    published_at: i64,
    list: String,
}

fn kept(dir: &Path) -> Option<(Revocations, i64)> {
    let text = std::fs::read_to_string(dir.join(LIST)).ok()?;
    let k: Kept = serde_json::from_str(&text).ok()?;
    Some((Revocations::from_google(&k.list, k.fetched_at).ok()?, k.published_at))
}

/// The revocation list to check with at `now`, fetched from `url` when the kept copy is a day old, and a line to show
/// when a fetch failed. None when no Android app is trusted.
pub async fn revocations(dir: &Path, pins: &Pins, url: &str, now: i64) -> (Option<Revocations>, Option<String>) {
    if pins.android_apps.is_empty() {
        return (None, None);
    }
    let old = kept(dir);
    if let Some((list, _)) = &old
        && now - list.fetched_at() < REFRESH
    {
        return (Some(list.clone()), None);
    }
    match refresh(dir, url, old.as_ref(), now).await {
        Ok(list) => (Some(list), None),
        Err(e) => (old.map(|(l, _)| l), Some(format!("Couldn't refresh Google's revocation list: {e}"))),
    }
}

async fn refresh(dir: &Path, url: &str, old: Option<&(Revocations, i64)>, now: i64) -> anyhow::Result<Revocations> {
    // HTTPS only, redirects included, whatever URL a caller passes: the list isn't signed, so TLS is all that vouches
    // for it. Only a test build talks plain HTTP, to its local server.
    let client = reqwest::Client::builder()
        .https_only(cfg!(not(test)))
        .redirect(reqwest::redirect::Policy::limited(3))
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut r = client.get(url).send().await?.error_for_status()?;
    let published = r
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| jiff::fmt::rfc2822::DateTimeParser::new().parse_timestamp(s).ok())
        .map(|t| t.as_second());
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        anyhow::ensure!(body.len() + chunk.len() <= MAX_BYTES, "the list is larger than 4 MiB");
        body.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(body).context("the list isn't UTF-8")?;
    let list = Revocations::from_google(&text, now).map_err(|e| anyhow::anyhow!(e))?;
    list.replaces(published, old.map(|(l, p)| (l, *p)), now).map_err(|e| anyhow::anyhow!("{e}"))?;
    let k = Kept { fetched_at: now, published_at: published.unwrap_or_default(), list: text };
    let tmp = dir.join(format!(".{LIST}.{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(&k)?)?;
    std::fs::rename(&tmp, dir.join(LIST))?;
    Ok(list)
}

/// Each live device's confirmation on this machine.
pub fn confirmations(
    links: &[Link],
    s: &chain::State,
    pins: &Pins,
    revocations: Option<&Revocations>,
    now: i64,
) -> Vec<Confirmation> {
    attestation::of_chain(links, s, pins, revocations, now)
}

/// How `show` writes a phone's or Mac's confirmation.
pub fn shown(c: &Confirmation) -> String {
    match (&c.why, c.confirmed) {
        (_, true) => "confirmed".into(),
        (Some(why), false) => format!("not confirmed: {why}"),
        (None, false) => "not confirmed".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    const NOW: i64 = 1_796_860_800; // 10 Dec 2026
    const TUE: &str = "Tue, 08 Dec 2026 18:48:00 GMT";

    /// A one-route HTTP server answering with what `answer` holds (body, Last-Modified), counting requests.
    async fn server(answer: Arc<Mutex<(String, Option<&'static str>)>>, hits: Arc<Mutex<u32>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                *hits.lock().unwrap() += 1;
                let (body, lm) = answer.lock().unwrap().clone();
                let lm = lm.map(|l| format!("Last-Modified: {l}\r\n")).unwrap_or_default();
                let head =
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{lm}Connection: close\r\n\r\n", body.len());
                let _ = sock.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        format!("http://{addr}/status")
    }

    fn list(serials: &[&str]) -> String {
        let entries: serde_json::Map<String, serde_json::Value> =
            serials.iter().map(|s| ((*s).to_string(), serde_json::json!({"status": "REVOKED"}))).collect();
        serde_json::json!({"entries": entries}).to_string()
    }

    fn android_pins() -> Pins {
        let mut p = Pins::production();
        p.android_apps = vec![AndroidApp { package: "ai.example.app".into(), digests: vec!["ab".repeat(32)] }];
        p
    }

    #[test]
    fn the_trusted_apps_come_from_the_config_folder_only() {
        let dir = tempfile::tempdir().unwrap();
        assert!(trusted(dir.path()).unwrap().is_none());
        std::fs::write(
            dir.path().join(FILE),
            r#"{"appleApps": [{"kind": "phone", "appId": "ABCDE12345.ai.example.app"}], "androidApps": []}"#,
        )
        .unwrap();
        let pins = trusted(dir.path()).unwrap().unwrap();
        assert_eq!((pins.apple_apps.len(), pins.apple_roots.clone()), (1, Pins::production().apple_roots));
        std::fs::write(dir.path().join(FILE), r#"{"appleApps": [], "extra": 1}"#).unwrap();
        assert!(trusted(dir.path()).is_err());
    }

    #[tokio::test]
    async fn the_list_is_fetched_once_a_day_and_a_bad_answer_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let answer = Arc::new(Mutex::new((list(&["1a", "2b", "3c", "4d"]), Some(TUE))));
        let hits = Arc::new(Mutex::new(0));
        let url = server(answer.clone(), hits.clone()).await;
        let pins = android_pins();

        let (l, note) = revocations(dir.path(), &pins, &url, NOW).await;
        assert_eq!((l.unwrap().len(), note), (4, None));
        // Within a day, the kept copy, with no fetch.
        let (l, _) = revocations(dir.path(), &pins, &url, NOW + 3600).await;
        assert_eq!((l.unwrap().fetched_at(), *hits.lock().unwrap()), (NOW, 1));
        // A day on, a list cut short is refused, and the kept one stays, with a line saying why.
        *answer.lock().unwrap() = (list(&["1a"]), Some(TUE));
        let (l, note) = revocations(dir.path(), &pins, &url, NOW + 25 * 3600).await;
        assert_eq!(l.unwrap().len(), 4);
        assert!(note.unwrap().contains("1 entries against 4"));
        // An undated one too.
        *answer.lock().unwrap() = (list(&["1a", "2b", "3c", "4d", "5e"]), None);
        let (_, note) = revocations(dir.path(), &pins, &url, NOW + 25 * 3600).await;
        assert!(note.unwrap().contains("Last-Modified"));
        // A good one replaces it.
        *answer.lock().unwrap() = (list(&["1a", "2b", "3c", "4d", "5e"]), Some(TUE));
        let (l, note) = revocations(dir.path(), &pins, &url, NOW + 25 * 3600).await;
        assert_eq!((l.unwrap().len(), note), (5, None));
        // No Android app trusted: no list, no fetch.
        let before = *hits.lock().unwrap();
        assert!(revocations(dir.path(), &Pins::production(), &url, NOW + 50 * 3600).await.0.is_none());
        assert_eq!(*hits.lock().unwrap(), before);
    }
}
