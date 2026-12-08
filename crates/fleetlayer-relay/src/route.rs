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

use crate::{Frame, HELLO_TIMEOUT, Relay, Tunnel};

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

async fn start(relay: &Relay, mut tcp: TcpStream, peer: IpAddr) -> anyhow::Result<Started> {
    let (client, mut buf) = if relay.cfg.proxy_protocol {
        let (addr, rest) = crate::proxy::read(&mut tcp).await?;
        (addr.unwrap_or(peer), rest)
    } else {
        (peer, Vec::new())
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
    if let Err(why) = to_plane(&relay, &tunnel, tcp, buf).await {
        tracing::debug!(%client, label, why, "a connection through the relay ended");
    }
}

/// Splices a connection for the relay's own name to its API, over loopback, noting the client's address for the
/// API's limits.
async fn to_api(
    relay: &Relay,
    mut tcp: TcpStream,
    client: IpAddr,
    buf: Vec<u8>,
    api: SocketAddr,
) -> anyhow::Result<()> {
    let mut local = TcpStream::connect(api).await?;
    let port = local.local_addr()?.port();
    relay.loopback.lock().expect("loopback").insert(port, client);
    let done = async {
        local.write_all(&buf).await?;
        tokio::io::copy_bidirectional(&mut tcp, &mut local).await
    }
    .await;
    relay.loopback.lock().expect("loopback").remove(&port);
    done?;
    Ok(())
}

/// Hands a connection to its control plane: announces it on the tunnel, waits for the plane to open its side, then
/// copies bytes both ways, the ClientHello first.
async fn to_plane(relay: &Relay, tunnel: &Arc<Tunnel>, tcp: TcpStream, buf: Vec<u8>) -> Result<(), &'static str> {
    let limits = &relay.cfg.limits;
    if tunnel.over_cap.load(Ordering::Relaxed) {
        return Err("the name is past its monthly bytes");
    }
    let Ok(_stream) = tunnel.streams.clone().try_acquire_owned() else {
        return Err("the name has its most connections open");
    };
    if !tunnel.admit(limits.connections_per_second) {
        return Err("the name is over its connections a second");
    }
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
    pump(tcp, buf, ws, tunnel).await.map_err(|_| "the connection broke")
}

async fn pump(tcp: TcpStream, first: Vec<u8>, ws: WebSocket, tunnel: &Tunnel) -> anyhow::Result<()> {
    let (mut sink, mut stream) = ws.split();
    let (mut rd, mut wr) = tcp.into_split();
    tunnel.bytes.fetch_add(first.len() as u64, Ordering::Relaxed);
    sink.send(Message::Binary(first.into())).await?;
    let up = async {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            let n = rd.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            tunnel.bytes.fetch_add(n as u64, Ordering::Relaxed);
            sink.send(Message::Binary(chunk[..n].to_vec().into())).await?;
        }
        let _ = sink.close().await;
        anyhow::Ok(())
    };
    let down = async {
        while let Some(msg) = stream.next().await {
            match msg? {
                Message::Binary(data) => {
                    tunnel.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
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
