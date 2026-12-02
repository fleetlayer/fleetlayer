//! A node's token file after `node add` (sc-8724, `docs/guides/recreated-machines.md`):
//!
//! - It may hold a one-time join token (`flj_`): before linking, the node trades it at the control plane's `POST
//!   /v1/nodes/join` for its own token, pinning its public key in the same call, and writes that token over it.
//! - The control plane may send a new token over the link (`link/token_rotate`): the node writes it whole in place of
//!   the old one, then answers. If it can't, it says so and keeps the old one.
//!
//! Tokens never appear in logs or errors.

use std::path::Path;

use fleetlayer_protocol::link as l;

/// What a join token starts with.
pub const JOIN_PREFIX: &str = "flj_";

/// The join address for a link URL: `wss://host/…/v1/link` → `https://host/…/v1/nodes/join` (and `ws` → `http`, as the
/// link itself goes).
pub fn join_url(link: &str) -> anyhow::Result<String> {
    let (scheme, rest) = if let Some(r) = link.strip_prefix("wss://") {
        ("https", r)
    } else if let Some(r) = link.strip_prefix("ws://") {
        ("http", r)
    } else {
        anyhow::bail!("the control plane's link URL {link:?} isn't wss:// or ws://");
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, String::new()));
    anyhow::ensure!(!host.is_empty(), "the control plane's link URL {link:?} names no host");
    let base = path.strip_suffix("/v1/link").unwrap_or("");
    Ok(format!("{scheme}://{host}{base}/v1/nodes/join"))
}

/// If the token file holds a join token, trade it for the node's own token and write that in its place. Nothing to do
/// when it holds a node token already.
pub async fn exchange_if_joining(token_file: &Path, link_url: &str, public_key: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(token_file)
        .map_err(|e| anyhow::anyhow!("reading the node token {}: {e}", token_file.display()))?;
    let join = text.trim();
    if !join.starts_with(JOIN_PREFIX) {
        return Ok(());
    }
    let url = join_url(link_url)?;
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build()?;
    let resp = http
        .post(&url)
        .bearer_auth(join)
        .json(&l::JoinRequest { public_key: public_key.to_string() })
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("the control plane at {url} didn't answer the join: {}", e.without_url()))?;
    let status = resp.status();
    if !status.is_success() {
        // The control plane's own words, which never name the token; short, in case something else answered.
        let why: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
        anyhow::bail!(
            "the join token in {} was refused ({status}): {}",
            token_file.display(),
            if why.trim().is_empty() { "no reason given".into() } else { why }
        );
    }
    let answer: l::JoinAnswer =
        resp.json().await.map_err(|_| anyhow::anyhow!("the control plane's answer to the join wasn't readable"))?;
    if !answer.token.starts_with("fln_") {
        anyhow::bail!("the control plane's answer to the join didn't hold a node token");
    }
    keep(token_file, &answer.token).map_err(|e| {
        anyhow::anyhow!("joined as {}, but couldn't write its token to {}: {e}", answer.node, token_file.display())
    })?;
    tracing::info!(node = %answer.node, "joined the control plane with a join token: the node's own token is in its token file now");
    Ok(())
}

/// Write `token` whole in place of the token file (mode 0600, renamed into place).
pub fn keep(token_file: &Path, token: &str) -> std::io::Result<()> {
    crate::inbox::write_private(token_file, format!("{token}\n").as_bytes())
}

/// `link/token_rotate`: keep the new token the control plane sent, or say why not (the old one stays).
pub fn rotate(token_file: Option<&Path>, r: &l::TokenRotate) -> Result<(), String> {
    let Some(file) = token_file else { return Err("this node has no token file".into()) };
    if !r.token.starts_with("fln_") || r.token.len() > 200 || r.token.chars().any(char::is_whitespace) {
        return Err("that isn't a node token".into());
    }
    keep(file, &r.token).map_err(|e| format!("writing {}: {e}", file.display()))?;
    tracing::info!("the control plane rotated this node's token: the new one is in its token file");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_join_address_follows_the_link() {
        assert_eq!(join_url("wss://c.example.com/v1/link").unwrap(), "https://c.example.com/v1/nodes/join");
        assert_eq!(join_url("ws://10.0.0.5:8080/v1/link").unwrap(), "http://10.0.0.5:8080/v1/nodes/join");
        assert_eq!(join_url("wss://c.example.com/fleet/v1/link").unwrap(), "https://c.example.com/fleet/v1/nodes/join");
        assert!(join_url("https://c.example.com/v1/link").is_err());
        assert_eq!(join_url("wss://c.example.com/v1/link?x=1").unwrap(), "https://c.example.com/v1/nodes/join");
    }

    #[test]
    fn a_rotated_token_is_written_whole_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("node-token");
        std::fs::write(&f, "fln_old\n").unwrap();
        rotate(Some(&f), &l::TokenRotate { token: "fln_new".into() }).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "fln_new\n");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        // Not a node token: refused, and the file keeps the old one.
        let e = rotate(Some(&f), &l::TokenRotate { token: "flj_x".into() }).unwrap_err();
        assert!(!e.contains("flj_x"), "never names the token: {e}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "fln_new\n");
        assert!(rotate(None, &l::TokenRotate { token: "fln_y".into() }).is_err());
    }
}
