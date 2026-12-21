//! `reach: tunnel`: for a box that can't reach the control plane's address itself (a plane on a laptop or behind NAT).
//! The provisioner keeps an SSH connection to the box with one remote forward, from a fixed port on the box's loopback
//! to a small listener on the provisioner's own loopback. The box's node links to `ws://127.0.0.1:<port>/v1/link`, and
//! the listener passes on only the link and the join to the plane. Nothing else of the plane (its admin API, webhooks,
//! the dashboard's routes) is reachable from the box. The listener drops any forwarded-for headers a box sends, so a
//! box can't pose as another address.
//!
//! The SSH connection uses the provisioner's own key and the box's pinned host key, like every other step, and the
//! box's sshd allows that one remote forward and nothing else (`PermitListen`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::transport::{BoxAddr, Ssh};

/// The port on the box's loopback that its node links to.
pub const BOX_PORT: u16 = 47100;

/// The paths a box may reach, below the plane's base path.
const PATHS: [&str; 2] = ["/v1/link", "/v1/nodes/join"];

/// Headers a box mustn't set: who it is comes from the connection, never from what it says.
const DROPPED: [&str; 7] = [
    "host",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
    "proxy-authorization",
];

/// Headers a request may have once at most: two of one is how one server is made to read a request another doesn't.
const SINGLE: [&str; 5] = ["host", "content-length", "transfer-encoding", "upgrade", "connection"];

/// The most a request's head may be.
const MAX_HEAD: usize = 16 * 1024;

/// Where the plane is, from the node template's `control.url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The path in front of `/v1/link`, if the plane is served under one.
    pub base: String,
}

impl Upstream {
    pub fn parse(url: &str) -> Result<Upstream, String> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("ws://") {
            (false, r)
        } else {
            return Err(format!("the control plane's link URL {url:?} isn't wss:// or ws://"));
        };
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let (hostport, path) = rest.split_once('/').map_or((rest, String::new()), |(h, p)| (h, format!("/{p}")));
        let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
            match v6.split_once(']') {
                Some((h, "")) => (format!("[{h}]"), if tls { 443 } else { 80 }),
                Some((h, p)) => (
                    format!("[{h}]"),
                    p.strip_prefix(':').and_then(|p| p.parse().ok()).ok_or_else(|| format!("a bad port in {url:?}"))?,
                ),
                None => return Err(format!("a bad address in {url:?}")),
            }
        } else {
            match hostport.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse().map_err(|_| format!("the port in {url:?} isn't a number"))?),
                None => (hostport.to_string(), if tls { 443 } else { 80 }),
            }
        };
        if host.is_empty() {
            return Err(format!("the control plane's link URL {url:?} names no host"));
        }
        let base = path.strip_suffix("/v1/link").unwrap_or("").to_string();
        Ok(Upstream { tls, host, port, base })
    }

    /// The `Host` header the plane expects.
    fn host_header(&self) -> String {
        if self.port == if self.tls { 443 } else { 80 } {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Whether the plane's address is one a rented box can't reach: loopback, private, link-local or an overlay's
    /// shared space, or a name with no dots (`localhost`, a LAN name).
    pub fn private(&self) -> bool {
        let h = self.host.trim_start_matches('[').trim_end_matches(']');
        match h.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(v4)) => {
                let o = v4.octets();
                v4.is_loopback() || v4.is_private() || v4.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
            }
            Ok(std::net::IpAddr::V6(v6)) => {
                let s = v6.segments();
                v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
            }
            Err(_) => !h.contains('.') || h.ends_with(".local") || h.ends_with(".internal") || h.ends_with(".lan"),
        }
    }
}

/// What keeps a box's end of the tunnel open: SSH's remote forward, or nothing for a local test box (which reaches
/// the listener directly).
#[async_trait::async_trait]
pub trait Hold: Send + Sync {
    /// The port the box's node links to, given the listener's.
    fn box_port(&self, local: u16) -> u16;
    /// Hold the forward open until it drops; why it dropped.
    async fn hold(&self, to: &BoxAddr, local: u16) -> String;
}

/// `ssh -N -R 127.0.0.1:BOX_PORT:127.0.0.1:<listener>` with the provisioner's key and the box's pinned host key.
pub struct SshHold(pub Ssh);

#[async_trait::async_trait]
impl Hold for SshHold {
    fn box_port(&self, _local: u16) -> u16 {
        BOX_PORT
    }

    async fn hold(&self, to: &BoxAddr, local: u16) -> String {
        let mut cmd = tokio::process::Command::new("ssh");
        cmd.args(self.0.tunnel_args(to, BOX_PORT, local))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        match cmd.spawn() {
            Err(e) => format!("ssh: {e}"),
            Ok(child) => match child.wait_with_output().await {
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    let last = err.lines().last().unwrap_or("no output").trim().to_string();
                    format!("ssh exited ({}): {last}", o.status)
                }
                Err(e) => format!("ssh: {e}"),
            },
        }
    }
}

/// A local test box: on this machine, so its node reaches the listener itself.
pub struct LocalHold;

#[async_trait::async_trait]
impl Hold for LocalHold {
    fn box_port(&self, local: u16) -> u16 {
        local
    }

    async fn hold(&self, _to: &BoxAddr, _local: u16) -> String {
        std::future::pending::<()>().await;
        String::new()
    }
}

/// The link URL a tunnelled box's node uses.
pub fn box_url(port: u16) -> String {
    format!("ws://127.0.0.1:{port}/v1/link")
}

/// Listen on the provisioner's loopback (on `port`, or any free one) and pass the link and the join on to the plane.
pub async fn listen(port: u16, up: Upstream) -> std::io::Result<(u16, tokio::task::JoinHandle<()>)> {
    let l = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(_) if port != 0 => TcpListener::bind(("127.0.0.1", 0)).await?,
        Err(e) => return Err(e),
    };
    let port = l.local_addr()?.port();
    let up = Arc::new(up);
    // One box needs a link and the odd join at once: a few connections, never thousands.
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let task = tokio::spawn(async move {
        loop {
            let conn = match l.accept().await {
                Ok((c, _)) => c,
                Err(e) => {
                    // Out of file descriptors and the like: wait rather than spin.
                    tracing::warn!("tunnel listener: {e}");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            };
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                drop(conn);
                continue;
            };
            let up = up.clone();
            tokio::spawn(async move {
                if let Err(e) = forward(conn, &up).await {
                    tracing::debug!("tunnel: {e}");
                }
                drop(slot);
            });
        }
    });
    Ok((port, task))
}

/// At most this many connections through one box's tunnel at once.
const MAX_CONNECTIONS: usize = 8;

/// A plain request (the join) and its answer must be done within this.
const PLAIN_DEADLINE: Duration = Duration::from_secs(120);

async fn refuse(conn: &mut TcpStream, status: &str) {
    let _ =
        conn.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
    let _ = conn.shutdown().await;
}

/// One connection from a box: one request, checked, rewritten and passed on, and only its answer passed back. A
/// WebSocket upgrade the plane accepts (a 101) then carries on both ways.
async fn forward(mut conn: TcpStream, up: &Upstream) -> Result<(), String> {
    let (head, rest) = match tokio::time::timeout(Duration::from_secs(30), read_head(&mut conn)).await {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("no request within 30 seconds".into()),
    };
    let req = match Request::parse(&head) {
        Ok(r) => r,
        Err(e) => {
            refuse(&mut conn, "400 Bad Request").await;
            return Err(e);
        }
    };
    if !PATHS.iter().any(|p| req.path == *p || req.path.starts_with(&format!("{p}?"))) {
        refuse(&mut conn, "404 Not Found").await;
        return Ok(());
    }
    if req.chunked {
        refuse(&mut conn, "411 Length Required").await;
        return Ok(());
    }
    // Nothing may follow an upgrade's head until the plane has said yes: bytes sent early would reach the plane as a
    // second request if it said no.
    if req.upgrade && !rest.is_empty() {
        refuse(&mut conn, "400 Bad Request").await;
        return Err("bytes after an upgrade's head".into());
    }
    let out = req.rewrite(up);
    let tcp = TcpStream::connect((up.host.trim_start_matches('[').trim_end_matches(']'), up.port))
        .await
        .map_err(|e| format!("connecting to the control plane: {e}"))?;
    let go = async {
        if up.tls {
            let tls = tls_connect(tcp, &up.host).await?;
            relay(&mut conn, tls, out, rest, &req).await
        } else {
            relay(&mut conn, tcp, out, rest, &req).await
        }
    };
    if req.upgrade {
        go.await
    } else {
        tokio::time::timeout(PLAIN_DEADLINE, go).await.map_err(|_| "the join took over two minutes".to_string())?
    }
}

async fn relay<U: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut TcpStream,
    mut up: U,
    head: Vec<u8>,
    rest: Vec<u8>,
    req: &Request,
) -> Result<(), String> {
    up.write_all(&head).await.map_err(|e| e.to_string())?;
    if !req.upgrade {
        // Exactly its body: anything after it is dropped, never sent on as another request.
        let mut body = rest;
        body.truncate(req.length);
        up.write_all(&body).await.map_err(|e| e.to_string())?;
        let mut left = req.length - body.len();
        let mut buf = [0u8; 8192];
        while left > 0 {
            let n = conn.read(&mut buf[..left.min(8192)]).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the box closed mid-body".into());
            }
            up.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            left -= n;
        }
    }
    let (answer, extra) = tokio::time::timeout(Duration::from_secs(60), read_head(&mut up))
        .await
        .map_err(|_| "no answer from the control plane within a minute".to_string())??;
    conn.write_all(&answer).await.map_err(|e| e.to_string())?;
    if req.upgrade && answer.starts_with(b"HTTP/1.1 101 ") {
        conn.write_all(&extra).await.map_err(|e| e.to_string())?;
        tokio::io::copy_bidirectional(conn, &mut up).await.map_err(|e| e.to_string())?;
        return Ok(());
    }
    // Only this answer's body goes back, then the connection closes: a second answer can't follow it.
    match answer_length(&answer) {
        Some(n) => {
            let mut body = extra;
            body.truncate(n);
            conn.write_all(&body).await.map_err(|e| e.to_string())?;
            let mut left = n - body.len();
            let mut buf = [0u8; 8192];
            while left > 0 {
                let got = up.read(&mut buf[..left.min(8192)]).await.map_err(|e| e.to_string())?;
                if got == 0 {
                    break;
                }
                conn.write_all(&buf[..got]).await.map_err(|e| e.to_string())?;
                left -= got;
            }
        }
        // No length (chunked, or until close): passed back for a few seconds at most, up to 1 MiB.
        None => {
            conn.write_all(&extra).await.map_err(|e| e.to_string())?;
            let mut limited = (&mut up).take(1024 * 1024);
            let _ = tokio::time::timeout(Duration::from_secs(10), tokio::io::copy(&mut limited, conn)).await;
        }
    }
    let _ = conn.shutdown().await;
    Ok(())
}

/// An answer's Content-Length, when it has exactly one and isn't chunked.
fn answer_length(head: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(head).ok()?;
    let mut length = None;
    for line in text.split("\r\n").skip(1) {
        let Some((k, v)) = line.split_once(':') else { continue };
        let k = k.trim().to_ascii_lowercase();
        if k == "transfer-encoding" {
            return None;
        }
        if k == "content-length" {
            if length.is_some() {
                return None;
            }
            length = Some(v.trim().parse().ok()?);
        }
    }
    length
}

async fn tls_connect(tcp: TcpStream, host: &str) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // The process's default provider if one is installed, else aws-lc-rs: rustls's default, with the post-quantum key
    // exchange first (sc-9054).
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS settings: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.trim_start_matches('[').trim_end_matches(']').to_string())
        .map_err(|e| format!("the control plane's name {host:?}: {e}"))?;
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| format!("TLS to the control plane: {e}"))
}

/// Read up to the end of a head (`\r\n\r\n`): the head, and whatever came after it.
async fn read_head<R: AsyncRead + Unpin>(r: &mut R) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err("a request head over 16 KiB".into());
        }
        let n = r.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the connection closed mid-head".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    upgrade: bool,
    chunked: bool,
    length: usize,
}

impl Request {
    fn parse(head: &[u8]) -> Result<Request, String> {
        let text = std::str::from_utf8(head).map_err(|_| "a request head that isn't text")?;
        let mut lines = text.split("\r\n");
        let first = lines.next().unwrap_or_default();
        let mut parts = first.split(' ');
        let (Some(method), Some(path), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("a bad request line {first:?}"));
        };
        if version != "HTTP/1.1" || !matches!(method, "GET" | "POST") || !path.starts_with('/') {
            return Err(format!("a request this tunnel doesn't pass on: {method} {path} {version}"));
        }
        let mut headers = Vec::new();
        let (mut upgrade, mut chunked, mut length) = (false, false, 0usize);
        let mut seen = HashSet::new();
        for line in lines.filter(|l| !l.is_empty()) {
            // Bare CR or LF, NUL and other control bytes would let one header hide another past this check.
            if line.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
                return Err("a control byte in a header".into());
            }
            if line.starts_with([' ', '\t']) {
                return Err("a folded header line".into());
            }
            let (k, v) = line.split_once(':').ok_or_else(|| format!("a bad header line {line:?}"))?;
            let (k, v) = (k.to_ascii_lowercase(), v.trim().to_string());
            if k.is_empty() || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_!#$%&'*+.^`|~".contains(&b)) {
                return Err(format!("a bad header name {k:?}"));
            }
            if SINGLE.contains(&k.as_str()) && !seen.insert(k.clone()) {
                return Err(format!("{k} twice"));
            }
            match k.as_str() {
                "upgrade" => {
                    if !v.eq_ignore_ascii_case("websocket") {
                        return Err(format!("an upgrade to {v:?}"));
                    }
                    upgrade = true;
                }
                "transfer-encoding" => chunked = true,
                "content-length" => length = v.parse().map_err(|_| "a bad Content-Length")?,
                _ => {}
            }
            headers.push((k, v));
        }
        // A WebSocket upgrade is a GET with no body; a POST is the join, which never upgrades.
        if upgrade && (method != "GET" || length > 0 || chunked) {
            return Err("an upgrade that isn't a plain GET".into());
        }
        if length > 1024 * 1024 {
            return Err("a request body over 1 MiB".into());
        }
        Ok(Request { method: method.into(), path: path.into(), headers, upgrade, chunked, length })
    }

    /// The head to send the plane: its own host and base path, no headers the box mustn't set, and a plain request
    /// asked to close after its answer.
    fn rewrite(&self, up: &Upstream) -> Vec<u8> {
        let mut out = format!("{} {}{} HTTP/1.1\r\nHost: {}\r\n", self.method, up.base, self.path, up.host_header());
        for (k, v) in &self.headers {
            if DROPPED.contains(&k.as_str()) || k == "connection" {
                continue;
            }
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str(if self.upgrade { "connection: upgrade\r\n" } else { "connection: close\r\n" });
        out.push_str("\r\n");
        out.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plane_is_read_from_the_link_url() {
        let u = Upstream::parse("wss://cp.example/v1/link").unwrap();
        assert_eq!(u, Upstream { tls: true, host: "cp.example".into(), port: 443, base: String::new() });
        let u = Upstream::parse("ws://10.0.0.2:8080/fleet/v1/link").unwrap();
        assert_eq!(u, Upstream { tls: false, host: "10.0.0.2".into(), port: 8080, base: "/fleet".into() });
        assert!(u.private());
        assert!(!Upstream::parse("wss://cp.example/v1/link").unwrap().private());
        assert!(Upstream::parse("ws://localhost:7000/v1/link").unwrap().private());
        assert!(Upstream::parse("ws://100.101.1.2/v1/link").unwrap().private());
        assert!(Upstream::parse("https://cp.example").is_err());
    }

    #[test]
    fn only_the_link_and_the_join_pass_rewritten() {
        let up = Upstream::parse("wss://cp.example:8443/base/v1/link").unwrap();
        let r = Request::parse(
            b"POST /v1/nodes/join HTTP/1.1\r\nHost: 127.0.0.1:47100\r\nX-Forwarded-For: 1.2.3.4\r\nConnection: keep-alive\r\nContent-Length: 2\r\n\r\n",
        )
        .unwrap();
        let out = String::from_utf8(r.rewrite(&up)).unwrap();
        assert!(out.starts_with("POST /base/v1/nodes/join HTTP/1.1\r\nHost: cp.example:8443\r\n"), "{out}");
        assert!(!out.to_lowercase().contains("forwarded") && !out.contains("keep-alive"), "{out}");
        assert!(out.contains("connection: close"));
        assert!(Request::parse(b"CONNECT cp:443 HTTP/1.1\r\n\r\n").is_err());
        assert!(Request::parse(b"GET /x HTTP/1.0\r\n\r\n").is_err());
    }

    async fn plane() -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let (head, _) = read_head(&mut c).await.unwrap();
                    let head = String::from_utf8(head).unwrap();
                    tx.send(head.clone()).unwrap();
                    if head.contains("?refuse") {
                        // A plane that says no and keeps the connection, reading whatever comes next.
                        c.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 3\r\n\r\nno!").await.unwrap();
                        while let Ok((more, _)) = read_head(&mut c).await {
                            tx.send(String::from_utf8_lossy(&more).into_owned()).unwrap();
                        }
                    } else if head.contains("upgrade: websocket") {
                        c.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n").await.unwrap();
                        let mut b = [0u8; 4];
                        c.read_exact(&mut b).await.unwrap();
                        c.write_all(&b).await.unwrap();
                    } else {
                        c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await.unwrap();
                    }
                });
            }
        });
        (port, rx)
    }

    async fn ask(port: u16, req: &[u8]) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        c.write_all(req).await.unwrap();
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), c.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn the_listener_passes_the_join_and_the_link_and_nothing_else() {
        let (plane_port, mut seen) = plane().await;
        let up = Upstream::parse(&format!("ws://127.0.0.1:{plane_port}/v1/link")).unwrap();
        let (port, _task) = listen(0, up).await.unwrap();

        let a = ask(port, b"GET /v1/admin/nodes HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert!(a.starts_with("HTTP/1.1 404"), "{a}");
        let a =
            ask(port, b"POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nX-Real-IP: 9.9.9.9\r\nContent-Length: 2\r\n\r\n{}")
                .await;
        assert!(a.ends_with("ok"), "{a}");
        let head = seen.recv().await.unwrap();
        assert!(head.starts_with("POST /v1/nodes/join HTTP/1.1"), "{head}");
        assert!(!head.to_lowercase().contains("x-real-ip"), "{head}");

        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        c.write_all(b"GET /v1/link HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
            .await
            .unwrap();
        let (answer, _) = read_head(&mut c).await.unwrap();
        assert!(answer.starts_with(b"HTTP/1.1 101"));
        c.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        c.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
        assert!(seen.recv().await.unwrap().starts_with("GET /v1/link HTTP/1.1"));
    }

    #[tokio::test]
    async fn requests_that_could_smuggle_a_second_one_are_refused() {
        let (plane_port, mut seen) = plane().await;
        let up = Upstream::parse(&format!("ws://127.0.0.1:{plane_port}/v1/link")).unwrap();
        let (port, _task) = listen(0, up).await.unwrap();
        let smuggled = "GET /v1/admin/nodes HTTP/1.1\r\nHost: cp\r\n\r\n";
        for (what, req) in [
            ("a POST upgrade", format!("POST /v1/link HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nContent-Length: 0\r\n\r\n{smuggled}")),
            ("bytes after an upgrade's head", format!("GET /v1/link HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n{smuggled}")),
            ("a bare LF in a header", "POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nX-A: 1\nX-Forwarded-For: 6.6.6.6\r\nContent-Length: 0\r\n\r\n".to_string()),
            ("two Hosts", "POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nHost: admin\r\nContent-Length: 0\r\n\r\n".to_string()),
            ("two Content-Lengths", "POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nContent-Length: 40\r\n\r\n".to_string()),
            ("a folded header", "POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nX-A: 1\r\n Transfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n".to_string()),
            ("an upgrade to something else", "GET /v1/link HTTP/1.1\r\nHost: x\r\nUpgrade: h2c\r\n\r\n".to_string()),
        ] {
            let a = ask(port, req.as_bytes()).await;
            assert!(a.starts_with("HTTP/1.1 400"), "{what}: {a}");
        }
        assert!(seen.try_recv().is_err(), "the control plane saw none of them");

        // A body's extra bytes are dropped, never sent on as a second request.
        let a = ask(
            port,
            format!("POST /v1/nodes/join HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{{}}{smuggled}").as_bytes(),
        )
        .await;
        assert!(a.ends_with("\r\n\r\nok"), "{a}");
        assert!(seen.recv().await.unwrap().starts_with("POST /v1/nodes/join"));

        // A refused upgrade: only its answer comes back, and the connection closes though the plane keeps it.
        let a =
            ask(port, b"GET /v1/link?refuse HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
                .await;
        assert!(a.starts_with("HTTP/1.1 400") && a.ends_with("no!"), "{a}");
        assert!(seen.recv().await.unwrap().starts_with("GET /v1/link?refuse"));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(seen.try_recv().is_err(), "nothing more reached the control plane");
    }
}
