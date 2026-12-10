//! The control plane's side: its key, claiming a name, and the tunnel that carries the name's connections to the
//! control plane's own TLS listener.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::{SinkExt, StreamExt};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::{Frame, Opened};

/// The control plane's key for the relay: Ed25519, kept as PKCS#8 in a file only its user reads.
pub struct Key(Ed25519KeyPair);

impl Key {
    /// Reads the key at `path`, or makes one there (mode 600) the first time.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        let pkcs8 = match std::fs::read(path) {
            Ok(b) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::metadata(path)?.permissions().mode();
                    anyhow::ensure!(
                        mode & 0o077 == 0,
                        "{} can be read by others (mode {:o}): chmod 600 it (on Kubernetes, a pod's fsGroup does this: set fsGroupChangePolicy: OnRootMismatch)",
                        path.display(),
                        mode & 0o777
                    );
                }
                b
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let rng = ring::rand::SystemRandom::new();
                let doc = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| anyhow::anyhow!("couldn't make a key"))?;
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                write_private(path, doc.as_ref())?;
                doc.as_ref().to_vec()
            }
            Err(e) => return Err(anyhow::anyhow!("reading {}: {e}", path.display())),
        };
        let pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|_| anyhow::anyhow!("{} isn't an Ed25519 key", path.display()))?;
        Ok(Self(pair))
    }

    pub fn public_base64(&self) -> String {
        STANDARD.encode(self.0.public_key().as_ref())
    }

    fn sign(&self, msg: &[u8]) -> String {
        STANDARD.encode(self.0.sign(msg).as_ref())
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// The name a relay gave this key.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Claimed {
    pub label: String,
    /// `https://<label>.<relay's name>`: the control plane's public address.
    pub address: String,
}

/// Asks the relay at `relay` (`https://fleetlayer.link`) for this key's name: a new one the first time, the same one
/// after.
pub async fn claim(relay: &str, key: &Key) -> anyhow::Result<Claimed> {
    let url = format!("{}/v1/names", relay.trim_end_matches('/'));
    let res = reqwest::Client::new()
        .post(&url)
        .json(&serde_json::json!({ "key": key.public_base64() }))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("couldn't reach the relay at {relay}: {e}"))?;
    let status = res.status();
    if !status.is_success() {
        let body = res.text().await.unwrap_or_default();
        anyhow::bail!("the relay refused: {status} {body}");
    }
    Ok(res.json().await?)
}

/// Connections the relay carries at once: past this, a new one isn't opened (the relay drops it after its
/// timeout), so a relay can't flood the control plane with connections.
const CARRIED: usize = 512;

/// Relayed connections to the control plane's listener, by the address they come from (this process's own end of
/// each): the client the relay named for each (see [`relayed_client`]).
static RELAYED: LazyLock<Mutex<HashMap<SocketAddr, IpAddr>>> = LazyLock::new(Default::default);

fn canonical(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}

/// The client behind a connection to the control plane's listener from `peer`, when that's a connection this
/// process opened for the relay (whatever address the listener is on). Anything else (another program on the
/// machine) gets `None`.
pub fn relayed_client(peer: SocketAddr) -> Option<IpAddr> {
    RELAYED.lock().expect("relayed").get(&canonical(peer)).copied()
}

/// How long the relay has to name a connection's client once its socket is open.
const OPENED_WAIT: Duration = Duration::from_secs(10);

/// Where the tunnel stands, for the control plane's `/healthz`. Times in Unix seconds.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub connected: bool,
    /// Since when it's been connected, or not.
    pub since: i64,
    pub last_error: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self { connected: false, since: jiff::Timestamp::now().as_second(), last_error: None }
    }
}

fn ws_url(relay: &str, path: &str) -> String {
    let base = relay.trim_end_matches('/');
    let base = base.strip_prefix("https://").map(|h| format!("wss://{h}")).unwrap_or_else(|| {
        base.strip_prefix("http://").map(|h| format!("ws://{h}")).unwrap_or_else(|| base.to_owned())
    });
    format!("{base}{path}")
}

/// Keeps the tunnel to `relay` open for `label`, forever, and carries each connection it announces to `target` (the
/// control plane's TLS listener). Reconnects after 1, 2, 4… seconds, up to a minute; a refusal (an unknown or blocked
/// name) waits five minutes.
pub async fn run(relay: String, key: Arc<Key>, label: String, target: SocketAddr, status: watch::Sender<Status>) {
    let mut wait = Duration::from_secs(1);
    loop {
        let began = std::time::Instant::now();
        let outcome = session(&relay, &key, &label, target, &status).await;
        let now = jiff::Timestamp::now().as_second();
        let refused = matches!(outcome, Err(Failure::Refused(_)));
        let error = match outcome {
            Ok(()) => "the relay closed the tunnel".to_owned(),
            Err(Failure::Refused(why) | Failure::Broken(why)) => why,
        };
        tracing::warn!(error, "relay: tunnel down");
        status.send_modify(|s| {
            if s.connected {
                s.since = now;
            }
            s.connected = false;
            s.last_error = Some(error);
        });
        if began.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(1);
        }
        let pause = if refused { Duration::from_secs(300) } else { wait };
        tokio::time::sleep(pause).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

enum Failure {
    /// The relay said no (unknown name, bad signature, blocked).
    Refused(String),
    /// The network or the relay broke.
    Broken(String),
}

fn broken(e: impl std::fmt::Display) -> Failure {
    Failure::Broken(e.to_string())
}

async fn session(
    relay: &str,
    key: &Key,
    label: &str,
    target: SocketAddr,
    status: &watch::Sender<Status>,
) -> Result<(), Failure> {
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url(relay, "/v1/tunnel")).await.map_err(broken)?;
    let nonce = match next_frame(&mut ws).await? {
        Frame::Hello { nonce } => nonce,
        other => return Err(Failure::Broken(format!("expected hello, got {other:?}"))),
    };
    let auth = Frame::Auth { name: label.to_owned(), sig: key.sign(&crate::auth_message(label, &nonce)) };
    ws.send(Message::Text(serde_json::to_string(&auth).expect("frames serialise").into())).await.map_err(broken)?;
    match next_frame(&mut ws).await? {
        Frame::Ready { address } => tracing::info!(address, "relay: tunnel open"),
        other => return Err(Failure::Broken(format!("expected ready, got {other:?}"))),
    }
    status.send_replace(Status { connected: true, since: jiff::Timestamp::now().as_second(), last_error: None });
    let carried = Arc::new(Semaphore::new(CARRIED));
    loop {
        match next_frame(&mut ws).await? {
            Frame::Open { id } => {
                let Ok(slot) = carried.clone().try_acquire_owned() else {
                    tracing::warn!("relay: {CARRIED} connections open already; a new one isn't carried");
                    continue;
                };
                let url = ws_url(relay, &format!("/v1/accept/{id}"));
                tokio::spawn(async move {
                    let _slot = slot;
                    if let Err(e) = carry(&url, target).await {
                        tracing::debug!(error = %e, "relay: a connection ended");
                    }
                });
            }
            other => tracing::debug!(?other, "relay: unexpected frame"),
        }
    }
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

/// The next frame, answering pings on the way (tungstenite queues the pong; the next send or flush writes it).
async fn next_frame(ws: &mut Ws) -> Result<Frame, Failure> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => {
                return serde_json::from_str(&t).map_err(|e| Failure::Broken(format!("a frame the relay sent: {e}")));
            }
            Some(Ok(Message::Ping(_))) => ws.flush().await.map_err(broken)?,
            Some(Ok(Message::Close(Some(f)))) if f.code == 4003.into() => {
                return Err(Failure::Refused(f.reason.to_string()));
            }
            Some(Ok(Message::Close(f))) => {
                return Err(Failure::Broken(f.map_or("closed".to_owned(), |f| f.reason.to_string())));
            }
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(broken(e)),
            None => return Err(Failure::Broken("closed".to_owned())),
        }
    }
}

/// Opens this side of one connection and copies bytes between it and `target`.
async fn carry(url: &str, target: SocketAddr) -> anyhow::Result<()> {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await?;
    // The relay names the client first; the plane's limits and audit log count that address, not loopback. A relay
    // from before that sends the client's bytes straight away: those go on, with no client named.
    let (client, first) = tokio::time::timeout(OPENED_WAIT, async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => break Ok((Some(serde_json::from_str::<Opened>(&t)?.client), None)),
                Some(Ok(Message::Binary(b))) => break Ok((None, Some(b))),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(other)) => anyhow::bail!("the relay sent {other:?} before the client's bytes"),
                Some(Err(e)) => return Err(e.into()),
                None => anyhow::bail!("the relay closed the connection before the client's bytes"),
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("the relay didn't name the client in time"))??;
    let mut tcp = TcpStream::connect(target).await?;
    let _ = tcp.set_nodelay(true);
    let local = canonical(tcp.local_addr()?);
    struct Forget(SocketAddr);
    impl Drop for Forget {
        fn drop(&mut self) {
            RELAYED.lock().expect("relayed").remove(&self.0);
        }
    }
    let _forget = client.map(|c| {
        RELAYED.lock().expect("relayed").insert(local, c);
        Forget(local)
    });
    if let Some(first) = first {
        tcp.write_all(&first).await?;
    }
    let (mut sink, mut stream) = ws.split();
    let (mut rd, mut wr) = tcp.into_split();
    let up = async {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            let n = rd.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            sink.send(Message::Binary(chunk[..n].to_vec().into())).await?;
        }
        let _ = sink.close().await;
        anyhow::Ok(())
    };
    let down = async {
        while let Some(msg) = stream.next().await {
            match msg? {
                Message::Binary(data) => wr.write_all(&data).await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = wr.shutdown().await;
        anyhow::Ok(())
    };
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_made_once_private_and_read_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("relay-key");
        let a = Key::load_or_create(&path).unwrap();
        let b = Key::load_or_create(&path).unwrap();
        assert_eq!(a.public_base64(), b.public_base64());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(dir.path().join("bad"), b"nope").unwrap();
        assert!(Key::load_or_create(&dir.path().join("bad")).is_err());
    }

    #[test]
    fn websocket_addresses_follow_the_relays_scheme() {
        assert_eq!(ws_url("https://fleetlayer.link/", "/v1/tunnel"), "wss://fleetlayer.link/v1/tunnel");
        assert_eq!(ws_url("http://127.0.0.1:9", "/v1/accept/x"), "ws://127.0.0.1:9/v1/accept/x");
    }
}
