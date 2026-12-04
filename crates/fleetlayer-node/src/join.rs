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

/// Whether an address is one a join may go to in the clear (`http://`, from a `ws://` link): loopback, private
/// (RFC 1918, RFC 4193), link-local, or the shared space Tailscale and other overlays use (100.64.0.0/10).
pub fn private_address(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return private_address(IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// A link over `ws://` or a join over `http://` sends a token in the clear, so it may only go to a host that resolves
/// to private addresses alone (`private_address`). Refused with the reason otherwise. Answers the address checked,
/// for the connection to use, so a second lookup can't land somewhere else (DNS rebinding); None for `wss://` and
/// `https://`, which need no check.
pub async fn clear_target(url: &str) -> anyhow::Result<Option<(String, std::net::SocketAddr)>> {
    let parsed = reqwest::Url::parse(url).map_err(|e| anyhow::anyhow!("the control plane's address {url:?}: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "ws") {
        return Ok(None);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let Some(host) = parsed.host_str() else { anyhow::bail!("the address {url:?} names no host") };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| anyhow::anyhow!("couldn't resolve {host}: {e}"))?
        .collect();
    let Some(first) = addrs.first().copied() else { anyhow::bail!("{host} resolves to no address") };
    if let Some(public) = addrs.iter().find(|a| !private_address(a.ip())) {
        anyhow::bail!(
            "refusing to send this node's token in the clear to {host} ({} isn't a private address): use a wss:// \
             link, or ws:// only on loopback or a private network",
            public.ip()
        );
    }
    Ok(Some((host, first)))
}

/// If the token file holds a join token, trade it for the node's own token and write that in its place. Nothing to do
/// when it holds a node token already.
pub async fn exchange_if_joining(
    token_file: &Path,
    link_url: &str,
    public_key: &str,
    identity: &age::x25519::Identity,
) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(token_file)
        .map_err(|e| anyhow::anyhow!("reading the node token {}: {e}", token_file.display()))?;
    let join = text.trim();
    if !join.starts_with(JOIN_PREFIX) {
        return Ok(());
    }
    let url = join_url(link_url)?;
    // Never redirected (a redirect could carry the token somewhere else), and in the clear only to the address checked.
    let mut http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none());
    if let Some((host, addr)) = clear_target(&url).await? {
        http = http.resolve(&host, addr);
    }
    let http = http.build()?;
    let post = |proof: Option<String>| {
        http.post(&url).bearer_auth(join).json(&l::JoinRequest { public_key: public_key.to_string(), proof }).send()
    };
    let didnt =
        |e: reqwest::Error| anyhow::anyhow!("the control plane at {url} didn't answer the join: {}", e.without_url());
    let mut resp = post(None).await.map_err(didnt)?;
    // The control plane already holds this key for the node (a machine resumed from its snapshot, sc-9206): it sealed
    // a nonce to the key, and opening it proves this node holds it, so the node keeps its enrolment.
    if resp.status() == reqwest::StatusCode::CONFLICT {
        let c: l::JoinChallenge =
            resp.json().await.map_err(|_| anyhow::anyhow!("the control plane's join challenge wasn't readable"))?;
        let nonce = open_challenge(identity, &c.challenge)?;
        resp = post(Some(nonce)).await.map_err(didnt)?;
    }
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

/// Open a join challenge: an armored age file sealed to this node's key, holding a nonce.
fn open_challenge(identity: &age::x25519::Identity, sealed: &str) -> anyhow::Result<String> {
    use std::io::Read;
    let dec = age::Decryptor::new(age::armor::ArmoredReader::new(sealed.as_bytes()))
        .map_err(|_| anyhow::anyhow!("the control plane's join challenge isn't sealed to anything this node reads"))?;
    let mut r = dec
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|_| anyhow::anyhow!("the join challenge isn't sealed to this node's key: the node's key changed"))?;
    let mut nonce = String::new();
    r.read_to_string(&mut nonce)?;
    anyhow::ensure!(
        nonce.len() <= 200 && nonce.chars().all(|c| c.is_ascii_hexdigit()),
        "a join challenge that isn't a nonce"
    );
    Ok(nonce)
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
    fn clear_joins_go_only_to_private_addresses() {
        for ok in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.100.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(private_address(ok.parse().unwrap()), "{ok}");
        }
        for no in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2001:4860::1", "::ffff:8.8.8.8"] {
            assert!(!private_address(no.parse().unwrap()), "{no}");
        }
    }

    #[tokio::test]
    async fn a_clear_join_to_a_public_host_is_refused() {
        crate::test_watchdog::watch();
        clear_target("http://127.0.0.1:7600/v1/nodes/join").await.unwrap();
        clear_target("http://[::1]:7600/v1/nodes/join").await.unwrap();
        clear_target("https://8.8.8.8/v1/nodes/join").await.unwrap();
        let e = clear_target("http://8.8.8.8:7600/v1/nodes/join").await.unwrap_err().to_string();
        assert!(e.contains("in the clear"), "{e}");
        // The link itself too: its node token goes in the clear over ws://.
        let e = clear_target("ws://8.8.8.8:7600/v1/link").await.unwrap_err().to_string();
        assert!(e.contains("in the clear"), "{e}");
        let (_, addr) = clear_target("ws://127.0.0.1:7600/v1/link").await.unwrap().unwrap();
        assert_eq!(addr.to_string(), "127.0.0.1:7600", "the address checked is the one to connect to");
        assert!(clear_target("wss://8.8.8.8/v1/link").await.unwrap().is_none());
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
