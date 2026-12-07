//! `fleetlayer plane root init` on a plane it just set up asks the account service which plane the setup code belongs
//! to before it makes the root (sc-10896). The card's check in `plane_init.rs` proves only that whatever answers at
//! the address is consistent with itself: an impostor there (a phishing link, a look-alike domain, a wrong address in a
//! script) takes any code, makes its own ID and echoes the recovery key back, and nothing is pinned yet on a first run.
//! The account service learns the plane's ID from the cell inside its cluster, never through that address, so its
//! answer is the independent one. It's asked by the code's SHA-256 (no sign-in, and the code never leaves this
//! device), and answers only the ID: `GET <account>/api/v1/planes/by-setup-code/<sha256>` → `{"plane_id": …}`, `null`
//! until the cell has reported it (within about a minute), 404 for a code it never gave.

use std::time::Duration;

use anyhow::bail;
use serde_json::Value;
use sha2::Digest;

/// Fleetlayer's hosted account service, which gives hosted planes' setup codes. `--account-url` names another (a
/// staging one).
pub const HOSTED_ACCOUNT_URL: &str = "https://api.fleetlayer.ai";

/// How long to wait for the account service to learn the plane's ID from its cell.
pub const WAIT: Duration = Duration::from_secs(180);

/// How often to ask while waiting.
const EVERY: Duration = Duration::from_secs(5);

/// Check that `code` belongs to plane `id`, as the account service at `account` says, waiting up to `wait` for it to
/// learn the ID. Errors, before anything is made or pinned, on another ID, a code it doesn't know, or no answer in time.
pub async fn confirm(
    client: &reqwest::Client,
    account: &str,
    code: &str,
    id: &str,
    wait: Duration,
) -> anyhow::Result<()> {
    let hash: String = sha2::Sha256::digest(code.trim().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let url = format!("{}/api/v1/planes/by-setup-code/{hash}", account.trim_end_matches('/'));
    let started = std::time::Instant::now();
    let mut last = String::from("it hasn't heard from the plane's cell yet");
    loop {
        match client.get(&url).send().await {
            Ok(r) => {
                let status = r.status().as_u16();
                let v: Value = serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or(Value::Null);
                match (status, v["plane_id"].as_str()) {
                    (200, Some(p)) if p == id => return Ok(()),
                    (200, Some(p)) => bail!(
                        "STOPPED: nothing was made or pinned. This address says it's plane {id}, but your account says \
                         this setup code belongs to plane {p}. The address isn't your plane: don't use it, and tell \
                         support@fleetlayer.ai where you got it"
                    ),
                    (200, None) => {}
                    (404, _) => bail!(
                        "stopped: nothing was made or pinned. Your account ({account}) didn't give this setup code, so \
                         it can't confirm plane {id}. Check the address, or, if this is a self-hosted plane with no \
                         account, run again with --self-hosted"
                    ),
                    _ => last = format!("it answered {status}"),
                }
            }
            Err(e) => last = e.to_string(),
        }
        if started.elapsed() >= wait {
            bail!(
                "stopped: nothing was made or pinned. Your account ({account}) hasn't confirmed plane {id} after {} \
                 seconds ({last}). Run the same command again (the set-up is kept), or pass --plane with the ID your \
                 plane's page shows now",
                wait.as_secs()
            );
        }
        tokio::time::sleep(EVERY.min(wait)).await;
    }
}
