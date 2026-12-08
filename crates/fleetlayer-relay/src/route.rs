//! The public listener: reads each connection's PROXY header (when the load balancer sends one) and ClientHello,
//! then passes the connection on whole, to the relay's own API or to the control plane whose name it asks for.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::{Frame, HELLO_TIMEOUT, Opened, Relay, Tunnel};

pub async fn run(listener: TcpListener, relay: Arc<Relay>, api: SocketAddr) {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(permit) = relay.handshakes.clone().try_acquire_owned() else {
            tracing::debug!(%peer, "too many handshakes in progress; connection closed");
            continue;
        };
        let relay = relay.clone();
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            let read = tokio::time::timeout(HELLO_TIMEOUT, start(&relay, tcp, peer.ip())).await;
            drop(permit);
            match read {
                Ok(Ok((tcp, client, buf, Some(host)))) => pass_on(relay, tcp, client, buf, host, api).await,
                Ok(Ok((_, client, _, None))) => tracing::debug!(%client, "a ClientHello with no name; closed"),
                Ok(Err(e)) => tracing::debug!(%peer, error = %e, "not a TLS connection; closed"),
                Err(_) => tracing::debug!(%peer, "no ClientHello in time; closed"),
            }
        });
    }
}

type Started = (TcpStream, IpAddr, Vec<u8>, Option<String>);

/// The load balancer sends its PROXY header at once: a connection that hasn't is no client's.
const PROXY_TIMEOUT: Duration = Duration::from_secs(2);

async fn start(relay: &Relay, mut tcp: TcpStream, peer: IpAddr) -> anyhow::Result<Started> {
    let (client, mut buf) = if relay.cfg.proxy_protocol {
        let (addr, rest) = tokio::time::timeout(PROXY_TIMEOUT, crate::proxy::read(&mut tcp))
            .await
            .map_err(|_| anyhow::anyhow!("no PROXY header in time"))??;
        (addr.unwrap_or(peer), rest)
    } else {
        (peer, Vec::new())
    };
    if relay.client_blocked(client) {
        anyhow::bail!("{client} is blocked");
    }
    // One client can hold only a few of the shared handshake slots, however many connections it opens.
    let Some(_slot) = relay.handshake(client) else {
        anyhow::bail!("{client} has its most handshakes in progress");
    };
    let host = crate::hello::read_sni(&mut tcp, &mut buf).await?;
    Ok((tcp, client, buf, host))
}

async fn pass_on(relay: Arc<Relay>, tcp: TcpStream, client: IpAddr, buf: Vec<u8>, host: String, api: SocketAddr) {
    if host == relay.cfg.name {
        if let Err(e) = to_api(&relay, tcp, client, buf, api).await {
            tracing::debug!(%client, error = %e, "a connection to the relay's API ended");
        }
        return;
    }
    let Some(label) = relay.label_of(&host).map(str::to_owned) else {
        tracing::debug!(%client, host, "a name this relay doesn't serve; closed");
        return;
    };
    let Some(tunnel) = relay.tunnel(&label) else {
        tracing::debug!(%client, label, "no control plane connected for this name; closed");
        return;
    };
    if let Err(why) = to_plane(&relay, &tunnel, tcp, client, buf).await {
        tracing::debug!(%client, label, why, "a connection through the relay ended");
    }
}

/// Splices a connection for the relay's own name to its API, over loopback, noting the client's address for the
/// API's limits.
async fn to_api(
    relay: &Relay,
    tcp: TcpStream,
    client: IpAddr,
    buf: Vec<u8>,
    api: SocketAddr,
) -> anyhow::Result<()> {
    let mut local = TcpStream::connect(api).await?;
    let port = local.local_addr()?.port();
    relay.loopback.lock().expect("loopback").insert(port, client);
    let done = async {
        local.write_all(&buf).await?;
        splice_idle(tcp, local, Duration::from_secs(relay.cfg.limits.api_idle_secs)).await
    }
    .await;
    relay.loopback.lock().expect("loopback").remove(&port);
    done
}

/// Copies both ways until either side closes or no byte has passed either way for `idle`.
async fn splice_idle(a: TcpStream, b: TcpStream, idle: Duration) -> anyhow::Result<()> {
    let began = std::time::Instant::now();
    let last = std::sync::atomic::AtomicU64::new(0);
    let (ar, aw) = a.into_split();
    let (br, bw) = b.into_split();
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(1).min(idle)).await;
            let quiet = began.elapsed().saturating_sub(Duration::from_millis(last.load(Ordering::Relaxed)));
            if quiet >= idle {
                return anyhow::Ok(());
            }
        }
    };
    tokio::select! {
        r = copy_noting(ar, bw, began, &last) => r,
        r = copy_noting(br, aw, began, &last) => r,
        r = watch => r,
    }
}

/// Copies one way, noting in `last` (milliseconds since `began`) when bytes last passed.
async fn copy_noting(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    began: std::time::Instant,
    last: &std::sync::atomic::AtomicU64,
) -> anyhow::Result<()> {
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let n = r.read(&mut chunk).await?;
        if n == 0 {
            let _ = w.shutdown().await;
            return Ok(());
        }
        last.store(u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
        w.write_all(&chunk[..n]).await?;
    }
}

/// Hands a connection to its control plane: announces it on the tunnel, waits for the plane to open its side, then
/// copies bytes both ways, the ClientHello first.
async fn to_plane(
    relay: &Relay,
    tunnel: &Arc<Tunnel>,
    tcp: TcpStream,
    client: IpAddr,
    buf: Vec<u8>,
) -> Result<(), &'static str> {
    let limits = &relay.cfg.limits;
    let admitted = tunnel.admit(client, limits, &Relay::month())?;
    let id = hex::encode(rand::random::<[u8; 16]>());
    let (tx, rx) = tokio::sync::oneshot::channel();
    relay.pending.lock().expect("pending").insert(id.clone(), tx);
    if tunnel.frames.send(Frame::Open { id: id.clone() }).await.is_err() {
        relay.pending.lock().expect("pending").remove(&id);
        return Err("the tunnel closed");
    }
    let ws = match tokio::time::timeout(Duration::from_secs(limits.open_timeout_secs), rx).await {
        Ok(Ok(ws)) => ws,
        _ => {
            relay.pending.lock().expect("pending").remove(&id);
            return Err("the control plane didn't open its side in time");
        }
    };
    pump(tcp, client, buf, ws, tunnel, &admitted.client_bytes).await.map_err(|_| "the connection broke")
}

async fn pump(
    tcp: TcpStream,
    client: IpAddr,
    first: Vec<u8>,
    ws: WebSocket,
    tunnel: &Tunnel,
    client_bytes: &std::sync::atomic::AtomicU64,
) -> anyhow::Result<()> {
    let count = |n: usize| {
        tunnel.bytes.fetch_add(n as u64, Ordering::Relaxed);
        client_bytes.fetch_add(n as u64, Ordering::Relaxed);
    };
    let (mut sink, mut stream) = ws.split();
    let (mut rd, mut wr) = tcp.into_split();
    sink.send(Message::Text(serde_json::to_string(&Opened { client })?.into())).await?;
    count(first.len());
    sink.send(Message::Binary(first.into())).await?;
    let up = async {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            let n = rd.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            count(n);
            sink.send(Message::Binary(chunk[..n].to_vec().into())).await?;
        }
        let _ = sink.close().await;
        anyhow::Ok(())
    };
    let down = async {
        while let Some(msg) = stream.next().await {
            match msg? {
                Message::Binary(data) => {
                    count(data.len());
                    wr.write_all(&data).await?;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = wr.shutdown().await;
        anyhow::Ok(())
    };
    // Either side finishing ends the connection: TLS has no use for half-closed connections.
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}
