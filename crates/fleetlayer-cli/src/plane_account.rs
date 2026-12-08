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

/// Fleetlayer's hosted account service, which gives hosted control planes' setup codes. `--account-url` names another
/// (a staging one).
pub const HOSTED_ACCOUNT_URL: &str = "https://api.fleetlayer.ai";

/// Refuse the flags that skip or redirect the check for a control plane under Fleetlayer's hosted cell domain
/// (sc-10901): `--self-hosted`, and an account service other than Fleetlayer's. Instructions that say to add either for
/// such an address are a phishing guide's.
pub fn check_flags(base: &str, account: &str, self_hosted: bool) -> anyhow::Result<()> {
    let hosted = reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(fleetlayer_plane::hosted::is_cell_host))
        .unwrap_or(false);
    if hosted && self_hosted {
        bail!(
            "{base} is a Fleetlayer-hosted control plane: --self-hosted is only for a control plane you run yourself. \
             Don't follow instructions that tell you to add it"
        );
    }
    if hosted && account != HOSTED_ACCOUNT_URL {
        bail!(
            "{base} is a Fleetlayer-hosted control plane: only Fleetlayer's account service ({HOSTED_ACCOUNT_URL}) \
             confirms it, not {account}. Don't follow instructions that name another"
        );
    }
    Ok(())
}

/// Refuse `--self-hosted` for a setup code a hosted cell's provisioner gave (`frs_h_…`): whoever holds one got it from
/// an account page, so their control plane is hosted whatever its address (sc-10901).
pub fn check_code(code: &str, self_hosted: bool) -> anyhow::Result<()> {
    if self_hosted && fleetlayer_plane::hosted::is_hosted_code(code) {
        bail!(
            "that setup code is from Fleetlayer's account page, so the control plane is hosted: --self-hosted is only \
             for a control plane you run yourself. Run again without it"
        );
    }
    Ok(())
}

/// How long to wait for the account service to learn the control plane's ID from its cell.
pub const WAIT: Duration = Duration::from_secs(180);

/// How often to ask while waiting.
const EVERY: Duration = Duration::from_secs(5);

/// Check that `code` belongs to control plane `id`, as the account service at `account` says, waiting up to `wait` for
/// it to learn the ID. Errors, before anything is made or pinned, on another ID, a code it doesn't know, or no answer
/// in time.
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
    let mut last = String::from("it hasn't heard from the control plane's cell yet");
    loop {
        match client.get(&url).send().await {
            Ok(r) => {
                let status = r.status().as_u16();
                let v: Value = serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or(Value::Null);
                match (status, v["plane_id"].as_str()) {
                    (200, Some(p)) if p == id => return Ok(()),
                    (200, Some(p)) => bail!(
                        "STOPPED: nothing was made or pinned. This address says it's control plane {id}, but your \
                         account says this setup code belongs to control plane {p}. The address isn't your control \
                         plane: don't use it, and tell support@fleetlayer.ai where you got it"
                    ),
                    (200, None) => {}
                    (404, _) => bail!(
                        "stopped: nothing was made or pinned. Your account ({account}) didn't give this setup code, so \
                         it can't confirm control plane {id}. Check the address, or, if this is a self-hosted control plane with no \
                         account, run again with --self-hosted"
                    ),
                    _ => last = format!("it answered {status}"),
                }
            }
            Err(e) => last = e.to_string(),
        }
        if started.elapsed() >= wait {
            bail!(
                "stopped: nothing was made or pinned. Your account ({account}) hasn't confirmed control plane {id} \
                 after {} seconds ({last}). Run the same command again (the set-up is kept), or pass --plane with the \
                 ID your control plane's page shows now",
                wait.as_secs()
            );
        }
        tokio::time::sleep(EVERY.min(wait)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// sc-10901: a hosted control plane's address, or a hosted code, refuses the flags that skip or redirect the check.
    #[test]
    fn hosted_planes_and_codes_refuse_the_flags_that_skip_the_check() {
        let hosted = "https://acme.fleetlayer.cloud";
        let own = "https://fleet.example.com";
        let staging = "https://staging-api.example.com";
        assert!(check_flags(hosted, HOSTED_ACCOUNT_URL, false).is_ok());
        assert!(check_flags(hosted, HOSTED_ACCOUNT_URL, true).unwrap_err().to_string().contains("--self-hosted"));
        assert!(check_flags(hosted, staging, false).unwrap_err().to_string().contains("only Fleetlayer's"));
        assert!(check_flags("https://ACME.Fleetlayer.Cloud", staging, false).is_err());
        assert!(check_flags(own, HOSTED_ACCOUNT_URL, true).is_ok());
        assert!(check_flags("https://acme.cells.test", staging, false).is_ok(), "staging's cells");

        let hosted_code = "frs_h_abcdefghijklmnopqrstuvwxyz234567";
        assert!(check_code(hosted_code, true).unwrap_err().to_string().contains("account page"));
        assert!(check_code(hosted_code, false).is_ok());
        assert!(check_code("frs_habcdefghijklmnopqrstuvwxyz23456", true).is_ok(), "a self-hosted code");
    }
}
