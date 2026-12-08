//! The relay end to end: a control plane claims a name, opens its tunnel, and a TLS client reaches the plane's own
//! TLS server through the relay with a full handshake the relay never takes part in.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::client::{self, Key};

const ZONE: &str = "relay.test";

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn config(dir: &std::path::Path, limits: Limits) -> Config {
    Config {
        listen: "127.0.0.1:0".into(),
        name: ZONE.into(),
        dir: dir.to_path_buf(),
        acme_directory: None,
        acme_root: None,
        proxy_protocol: false,
        limits,
    }
}

/// A control plane's TLS listener: a self-signed certificate for `host`, answering "hello from <host>" to any line.
async fn plane_server(host: &str) -> (SocketAddr, rustls::pki_types::CertificateDer<'static>) {
    let cert = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
    let der = cert.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let host = host.to_owned();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let (acceptor, host) = (acceptor.clone(), host.clone());
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let mut line = [0u8; 64];
                let n = tls.read(&mut line).await.unwrap_or(0);
                if n > 0 {
                    let _ = tls.write_all(format!("hello from {host}").as_bytes()).await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    (addr, der)
}

/// A TLS client through the relay's public port, trusting only `cert`. Returns what the server answered.
async fn visit(
    public: SocketAddr,
    host: &str,
    cert: &rustls::pki_types::CertificateDer<'static>,
) -> anyhow::Result<String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone())?;
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = TcpStream::connect(public).await?;
    let mut tls =
        tokio::time::timeout(Duration::from_secs(5), connector.connect(host.to_owned().try_into()?, tcp)).await??;
    tls.write_all(b"hi\n").await?;
    let mut out = String::new();
    tls.read_to_string(&mut out).await?;
    Ok(out)
}

async fn wait_until(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out");
}

#[tokio::test]
async fn a_plane_claims_a_name_and_a_client_reaches_it_through_the_relay() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(config(dir.path(), Limits::default()), false).await.unwrap();
    let api = format!("http://{}", running.api);

    let key = Arc::new(Key::load_or_create(&dir.path().join("plane").join("relay-key")).unwrap());
    let claimed = client::claim(&api, &key).await.unwrap();
    assert!(names::is_label(&claimed.label));
    assert_eq!(claimed.address, format!("https://{}.{ZONE}", claimed.label));
    assert_eq!(client::claim(&api, &key).await.unwrap(), claimed, "claiming again gives the same name");

    let host = format!("{}.{ZONE}", claimed.label);
    let (plane, cert) = plane_server(&host).await;
    let (status, watch) = tokio::sync::watch::channel(client::Status::default());
    tokio::spawn(client::run(api.clone(), key.clone(), claimed.label.clone(), plane, status));
    wait_until(|| watch.borrow().connected).await;

    assert_eq!(visit(running.public, &host, &cert).await.unwrap(), format!("hello from {host}"));
    // Many at once, each its own connection.
    let visits = (0..10).map(|_| visit(running.public, &host, &cert));
    for r in futures::future::join_all(visits).await {
        assert_eq!(r.unwrap(), format!("hello from {host}"));
    }

    // A name nobody claimed, another zone, or no tunnel: the connection is closed.
    assert!(visit(running.public, &format!("aaaaaaaaaa.{ZONE}"), &cert).await.is_err());
    assert!(visit(running.public, "elsewhere.example", &cert).await.is_err());

    // The bytes are counted for the monthly cap.
    let t = running.relay.tunnel(&claimed.label).unwrap();
    running.relay.flush(&claimed.label, &t).await;
    assert!(names::month_bytes(&running.relay.db, &claimed.label, &Relay::month()).await.unwrap() > 1000);
}

#[tokio::test]
async fn a_tunnel_needs_the_names_own_key_and_a_blocked_name_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(config(dir.path(), Limits::default()), false).await.unwrap();
    let api = format!("http://{}", running.api);
    let owner = Arc::new(Key::load_or_create(&dir.path().join("a")).unwrap());
    let thief = Arc::new(Key::load_or_create(&dir.path().join("b")).unwrap());
    let label = client::claim(&api, &owner).await.unwrap().label;

    // Another key can't carry the name.
    let (status, watch) = tokio::sync::watch::channel(client::Status::default());
    let unused: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let stolen = tokio::spawn(client::run(api.clone(), thief, label.clone(), unused, status));
    wait_until(|| watch.borrow().last_error.is_some()).await;
    assert_eq!(watch.borrow().last_error.as_deref(), Some("bad signature"));
    assert!(!watch.borrow().connected);
    stolen.abort();

    // The owner can, until the name is blocked.
    let (status, watch) = tokio::sync::watch::channel(client::Status::default());
    tokio::spawn(client::run(api.clone(), owner.clone(), label.clone(), unused, status));
    wait_until(|| watch.borrow().connected).await;
    assert!(names::set_blocked(&running.relay.db, &label, Some("abuse report")).await.unwrap());
    running.relay.tunnel(&label).unwrap().kick.notify_one();
    wait_until(|| !watch.borrow().connected).await;
    assert!(running.relay.tunnel(&label).is_none());
    // Its key can't claim a fresh name either.
    assert!(client::claim(&api, &owner).await.unwrap_err().to_string().contains("403"));
}

#[tokio::test]
async fn limits_a_name_past_its_bytes_or_connections() {
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits { connections_per_second: 2, names_per_address_per_day: 2, ..Limits::default() };
    let running = start(config(dir.path(), limits), false).await.unwrap();
    let api = format!("http://{}", running.api);
    let key = Arc::new(Key::load_or_create(&dir.path().join("k")).unwrap());
    let label = client::claim(&api, &key).await.unwrap().label;
    let host = format!("{label}.{ZONE}");
    let (plane, cert) = plane_server(&host).await;
    let (status, watch) = tokio::sync::watch::channel(client::Status::default());
    tokio::spawn(client::run(api.clone(), key, label.clone(), plane, status));
    wait_until(|| watch.borrow().connected).await;

    let burst = futures::future::join_all((0..6).map(|_| visit(running.public, &host, &cert))).await;
    let ok = burst.iter().filter(|r| r.is_ok()).count();
    assert!((2..6).contains(&ok), "a burst of 2 a second gets through, not all 6: {ok}");

    running.relay.tunnel(&label).unwrap().over_cap.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(visit(running.public, &host, &cert).await.is_err(), "past the month's bytes");

    // The address's names for the day.
    client::claim(&api, &Key::load_or_create(&dir.path().join("k2")).unwrap()).await.unwrap();
    let third = client::claim(&api, &Key::load_or_create(&dir.path().join("k3")).unwrap()).await;
    assert!(third.unwrap_err().to_string().contains("429"));
}

#[tokio::test]
async fn the_relays_own_pages_are_styled_and_health_answers() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(config(dir.path(), Limits::default()), false).await.unwrap();
    let base = format!("http://{}", running.api);
    let home = reqwest::get(&base).await.unwrap().text().await.unwrap();
    fleetlayer_web::check_page(&home, None).unwrap();
    assert!(home.contains("can't read what goes through"));
    let health: serde_json::Value = reqwest::get(format!("{base}/healthz")).await.unwrap().json().await.unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["tunnels"], 0);
    let res = reqwest::Client::new()
        .post(format!("{base}/v1/names"))
        .json(&serde_json::json!({"key": "short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn with_proxy_protocol_on_a_connection_without_a_header_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), Limits::default());
    cfg.proxy_protocol = true;
    let running = start(cfg, false).await.unwrap();
    let mut tcp = TcpStream::connect(running.public).await.unwrap();
    let hello = crate::hello::tests::client_hello(&format!("aaaaaaaaaa.{ZONE}"));
    tcp.write_all(&hello).await.unwrap();
    let mut b = [0u8; 1];
    assert_eq!(tcp.read(&mut b).await.unwrap_or(0), 0, "closed: no PROXY header");
}
