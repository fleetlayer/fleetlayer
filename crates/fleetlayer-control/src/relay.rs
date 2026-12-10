//! The control plane's side of the relay (docs/relay.md): with `tls.relay` set, it keeps a tunnel open to the relay
//! for its name under the relay's (`<label>.fleetlayer.link`), and the relay's connections arrive at its own TLS
//! listener as if they'd come straight in. `fleetlayer admin relay claim` gets the name in the first place.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use clap::Subcommand;
use fleetlayer_relay::client::{self, Key, Status};
use tokio::sync::watch;

/// Fleetlayer's public relay.
pub const DEFAULT_RELAY: &str = "https://fleetlayer.link";
/// Disconnected this long: a warning (a restart or a network blip takes less).
const WARN_SECS: i64 = 60;
/// Disconnected this long: degraded, since phones can't reach the plane.
const DEGRADED_SECS: i64 = 600;

static STATUS: OnceLock<watch::Receiver<Status>> = OnceLock::new();

#[derive(Subcommand)]
pub enum RelayCommand {
    /// Gets this control plane's name from a relay (a new one the first time, the same after) and prints its
    /// address. Its key is made in the TLS keys' directory.
    Claim {
        /// The relay.
        #[arg(long, default_value = DEFAULT_RELAY)]
        url: String,
    },
}

pub fn key_path(dir: &Path) -> PathBuf {
    dir.join("relay-key")
}

pub async fn command(
    cmd: &RelayCommand,
    tls: Option<&crate::tls::TlsSettings>,
    db_path: Option<&Path>,
) -> anyhow::Result<()> {
    match cmd {
        RelayCommand::Claim { url } => {
            let key = Key::load_or_create(&key_path(&crate::tls::key_dir(tls, db_path)?))?;
            let claimed = client::claim(url, &key).await?;
            println!("{}", claimed.address);
            Ok(())
        }
    }
}

/// The label of the one name under `relay`'s host among `names`.
fn label_for(relay: &str, names: &[String]) -> anyhow::Result<String> {
    let host = url::Url::parse(relay)?
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| anyhow::anyhow!("tls.relay: {relay} has no host"))?;
    let suffix = format!(".{host}");
    let labels: Vec<&str> = names.iter().filter_map(|n| n.strip_suffix(&suffix)).filter(|l| !l.contains('.')).collect();
    match labels.as_slice() {
        [one] => Ok((*one).to_owned()),
        [] => anyhow::bail!("tls.relay: none of tls.names is under {host} (run fleetlayer admin relay claim)"),
        _ => anyhow::bail!("tls.relay: more than one of tls.names is under {host}"),
    }
}

/// Starts the tunnel to `relay` for this plane's name, carrying connections to `listen` (the TLS listener), and gives
/// back that name.
pub fn start(relay: &str, dir: &Path, names: &[String], listen: SocketAddr) -> anyhow::Result<String> {
    let label = label_for(relay, names)?;
    let key = Arc::new(Key::load_or_create(&key_path(dir))?);
    let target =
        if listen.ip().is_unspecified() { SocketAddr::new([127, 0, 0, 1].into(), listen.port()) } else { listen };
    let (tx, rx) = watch::channel(Status::default());
    let _ = STATUS.set(rx);
    tracing::info!(relay, label, "relay: carrying this control plane's name");
    let host = url::Url::parse(relay)?.host_str().unwrap_or_default().to_ascii_lowercase();
    let name = format!("{label}.{host}");
    tokio::spawn(client::run(relay.to_owned(), key, label, target, tx));
    Ok(name)
}

/// The tunnel's state for `/healthz`, or none without a relay.
pub fn status() -> Option<Status> {
    STATUS.get().map(|rx| rx.borrow().clone())
}

/// Middleware for the TLS listener, inside `plain_connect_info`: a connection the relay carried reaches the listener
/// from loopback, so its `ConnectInfo` becomes the client the relay named, and the limits per address (joins, guests,
/// peers) and the audit log count that client rather than every relayed one as one.
pub async fn client_address(mut req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    use axum::extract::ConnectInfo;
    if let Some(ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>().copied()
        && let Some(client) = fleetlayer_relay::client::relayed_client(peer)
    {
        req.extensions_mut().insert(ConnectInfo(SocketAddr::new(client, peer.port())));
    }
    next.run(req).await
}

/// `/healthz`'s view of the tunnel: (degraded, warnings), both empty without a relay.
pub fn health(now: i64) -> (Vec<String>, Vec<String>) {
    let Some(rx) = STATUS.get() else { return (vec![], vec![]) };
    judge(&rx.borrow(), now)
}

fn judge(s: &Status, now: i64) -> (Vec<String>, Vec<String>) {
    if s.connected {
        return (vec![], vec![]);
    }
    let down = now.saturating_sub(s.since);
    let why = s.last_error.as_deref().map(|e| format!(" (last error: {e})")).unwrap_or_default();
    let line = format!("relay: no tunnel for {} minutes, so phones can't reach this control plane{why}", down / 60);
    match down {
        d if d >= DEGRADED_SECS => (vec![line], vec![]),
        d if d >= WARN_SECS => (vec![], vec![line]),
        _ => (vec![], vec![]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_is_the_one_name_under_the_relay() {
        let names = vec!["fleet.example.com".to_owned(), "k7m2qx4fpa.fleetlayer.link".to_owned()];
        assert_eq!(label_for("https://fleetlayer.link", &names).unwrap(), "k7m2qx4fpa");
        assert!(label_for("https://fleetlayer.link", &names[..1]).is_err());
        let two = vec!["aaaaaaaaaa.fleetlayer.link".to_owned(), "bbbbbbbbbb.fleetlayer.link".to_owned()];
        assert!(label_for("https://fleetlayer.link", &two).is_err());
        assert!(label_for("https://fleetlayer.link", &["a.b.fleetlayer.link".to_owned()]).is_err());
    }

    #[test]
    fn a_tunnel_down_warns_after_a_minute_and_degrades_after_ten() {
        let down = |since| Status { connected: false, since, last_error: Some("refused".into()) };
        assert_eq!(judge(&down(1000), 1030), (vec![], vec![]));
        let (d, w) = judge(&down(1000), 1100);
        assert!(d.is_empty() && w[0].contains("last error: refused"), "{w:?}");
        let (d, w) = judge(&down(1000), 1600);
        assert!(w.is_empty() && d[0].contains("10 minutes"), "{d:?}");
        assert_eq!(judge(&Status { connected: true, since: 0, last_error: None }, 99_999), (vec![], vec![]));
    }
}
