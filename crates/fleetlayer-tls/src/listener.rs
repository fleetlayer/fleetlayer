//! A TLS listener for `axum::serve`: handshakes run in tasks of their own (a slow client never holds up the others),
//! and connections that negotiated TLS-ALPN-01 are closed after the handshake instead of reaching the service.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::resolver::ACME_TLS_ALPN;

/// How long a client has to finish its handshake: long enough for a slow phone link, short enough that holding
/// connections open without finishing costs an attacker a steady stream of new ones.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Handshakes in progress at once. A connection arriving when they're all taken is closed straight away rather than
/// left waiting: accepting never stops, so the CA's check and real clients keep getting through between the floods.
const HANDSHAKES: usize = 4096;

pub struct TlsListener {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

/// The client's address on a TLS connection: [`plain_connect_info`] turns it into the `ConnectInfo<SocketAddr>` a
/// plain listener gives, so handlers don't need to know which listener a request came in on.
#[derive(Clone, Copy, Debug)]
pub struct TlsAddr(pub SocketAddr);

impl TlsListener {
    /// Starts accepting on `tcp` with `config` (from [`crate::Tls::server_config`]).
    pub fn new(tcp: TcpListener, config: Arc<rustls::ServerConfig>) -> std::io::Result<Self> {
        Self::with_slots(tcp, config, HANDSHAKES)
    }

    fn with_slots(tcp: TcpListener, config: Arc<rustls::ServerConfig>, handshakes: usize) -> std::io::Result<Self> {
        let local = tcp.local_addr()?;
        let (tx, ready) = mpsc::channel(64);
        let acceptor = TlsAcceptor::from(config);
        let slots = Arc::new(Semaphore::new(handshakes));
        tokio::spawn(async move {
            loop {
                let (tcp, peer) = match tcp.accept().await {
                    Ok(c) => c,
                    Err(e) => {
                        // Out of file descriptors and the like: wait rather than spin.
                        tracing::warn!(error = %e, "tls: accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                if tx.is_closed() {
                    return;
                }
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    tracing::debug!(%peer, "tls: too many handshakes in progress; connection closed");
                    drop(tcp);
                    continue;
                };
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut tls = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                        Ok(Ok(tls)) => tls,
                        Ok(Err(e)) => {
                            tracing::debug!(%peer, error = %e, "tls: handshake failed");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!(%peer, "tls: handshake timed out");
                            return;
                        }
                    };
                    if tls.get_ref().1.alpn_protocol() == Some(ACME_TLS_ALPN) {
                        // The CA's check is the handshake itself (RFC 8737 section 3): nothing more is read or sent.
                        tracing::info!(%peer, "tls: answered the CA's TLS-ALPN-01 check");
                        let _ = tls.shutdown().await;
                        return;
                    }
                    let _ = tx.send((tls, peer)).await;
                });
            }
        });
        Ok(Self { ready, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = TlsAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some((io, peer)) => (io, TlsAddr(peer)),
            // The accept loop only ends when this listener is dropped.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(TlsAddr(self.local))
    }
}

impl Connected<IncomingStream<'_, TlsListener>> for TlsAddr {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        *stream.remote_addr()
    }
}

/// Headers a proxy sets to say who its client was. Nothing proxies a TLS listener (it ends TLS itself, and a
/// passthrough ingress can't add headers inside it), so whatever these say came from the client.
const FORWARDED: [&str; 3] = ["x-forwarded-for", "x-real-ip", "forwarded"];

/// Middleware for a router served on a [`TlsListener`]: adds the `ConnectInfo<SocketAddr>` handlers read on a plain
/// listener (when served with `into_make_service_with_connect_info::<TlsAddr>()`), and drops the proxy headers a
/// client may have made up, so settings that trust a proxy in front of the plain listener never trust them here.
pub async fn plain_connect_info(
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    for name in FORWARDED {
        req.headers_mut().remove(name);
    }
    if let Some(ConnectInfo(TlsAddr(addr))) = req.extensions().get::<ConnectInfo<TlsAddr>>().copied() {
        req.extensions_mut().insert(ConnectInfo(addr));
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::DigitallySignedStruct;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use axum::serve::Listener;

    use super::*;
    use crate::resolver::Resolver;
    use crate::test_util::self_signed;

    /// Accepts any certificate: the tests check which one was served by comparing it.
    #[derive(Debug)]
    struct AnyCert;

    impl ServerCertVerifier for AnyCert {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
        }
    }

    fn client(alpn: &[&[u8]]) -> tokio_rustls::TlsConnector {
        let mut config =
            rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(AnyCert))
                .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        tokio_rustls::TlsConnector::from(Arc::new(config))
    }

    async fn served(
        addr: SocketAddr,
        name: &str,
        alpn: &[&[u8]],
    ) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
        let tcp = TcpStream::connect(addr).await?;
        client(alpn).connect(ServerName::try_from(name.to_owned()).unwrap(), tcp).await
    }

    fn server_config(resolver: Arc<Resolver>) -> Arc<rustls::ServerConfig> {
        let mut config =
            rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(resolver);
        config.alpn_protocols = vec![ACME_TLS_ALPN.to_vec(), b"http/1.1".to_vec()];
        Arc::new(config)
    }

    #[tokio::test]
    async fn serves_requests_answers_the_ca_and_refuses_other_names() {
        let resolver = Arc::new(Resolver::new(vec!["acme.example.com".into()]));
        let cert = self_signed("acme.example.com");
        resolver.install(cert.clone());
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener = TlsListener::new(tcp, server_config(resolver.clone())).unwrap();
        let addr = listener.local_addr().unwrap().0;
        let router = axum::Router::new()
            .route(
                "/",
                axum::routing::get(|ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: axum::http::HeaderMap| async move {
                    let forwarded = FORWARDED.iter().any(|h| headers.contains_key(*h));
                    format!("{forwarded} {}", peer.ip())
                }),
            )
            .layer(axum::middleware::from_fn(plain_connect_info));
        tokio::spawn(async move {
            axum::serve(listener, router.into_make_service_with_connect_info::<TlsAddr>()).await.unwrap();
        });

        // An ordinary client: the service's certificate, and its request reaches the router with its address.
        let mut tls = served(addr, "acme.example.com", &[b"http/1.1"]).await.unwrap();
        assert_eq!(tls.get_ref().1.peer_certificates().unwrap()[0], cert.cert[0]);
        tls.write_all(
            b"GET / HTTP/1.1\r\nhost: acme.example.com\r\nx-forwarded-for: 10.9.9.9\r\nx-real-ip: 10.9.9.9\r\n\
              forwarded: for=10.9.9.9\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut body = String::new();
        tls.read_to_string(&mut body).await.unwrap();
        assert!(body.starts_with("HTTP/1.1 200"), "{body}");
        assert!(body.ends_with("false 127.0.0.1"), "a made-up proxy header reached the router: {body}");

        // Another name, or none we know: no certificate, so no handshake.
        assert!(served(addr, "other.example.com", &[b"http/1.1"]).await.is_err());
        assert!(served(addr, "badacme.example.com", &[b"http/1.1"]).await.is_err());

        // The CA, with no check pending: refused. With one: the challenge certificate, then the connection closes
        // without a request being read.
        assert!(served(addr, "acme.example.com", &[ACME_TLS_ALPN]).await.is_err());
        let challenge = self_signed("acme.example.com");
        resolver.set_challenge("acme.example.com", challenge.clone()).unwrap();
        let mut tls = served(addr, "acme.example.com", &[ACME_TLS_ALPN]).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(ACME_TLS_ALPN));
        assert_eq!(tls.get_ref().1.peer_certificates().unwrap()[0], challenge.cert[0]);
        let _ = tls.write_all(b"GET / HTTP/1.1\r\nhost: acme.example.com\r\n\r\n").await;
        let mut rest = Vec::new();
        let _ = tls.read_to_end(&mut rest).await;
        assert!(rest.is_empty(), "the CA's connection got a response: {:?}", String::from_utf8_lossy(&rest));

        // A client offering both still negotiates acme-tls/1 and gets nothing but the handshake.
        let tls = served(addr, "acme.example.com", &[b"http/1.1", ACME_TLS_ALPN]).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(ACME_TLS_ALPN));
    }

    #[tokio::test]
    async fn a_client_that_never_finishes_its_handshake_holds_a_slot_without_stopping_accept() {
        let resolver = Arc::new(Resolver::new(vec!["acme.example.com".into()]));
        resolver.install(self_signed("acme.example.com"));
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut listener = TlsListener::with_slots(tcp, server_config(resolver), 1).unwrap();
        let addr = listener.local_addr().unwrap().0;
        tokio::spawn(async move {
            loop {
                let (mut io, _) = listener.accept().await;
                let _ = io.shutdown().await;
            }
        });
        // One silent connection takes the only slot: the next is closed at once (not left waiting in the backlog).
        let silent = TcpStream::connect(addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let refused = tokio::time::timeout(Duration::from_secs(2), served(addr, "acme.example.com", &[b"http/1.1"]));
        assert!(refused.await.expect("closed promptly, not queued").is_err());
        // Once it goes, the slot is free again.
        drop(silent);
        tokio::time::sleep(Duration::from_millis(100)).await;
        served(addr, "acme.example.com", &[b"http/1.1"]).await.unwrap();
    }
}
