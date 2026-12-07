//! The certificate authorities a node trusts for its `wss://` link to the control plane (and the streams beside it):
//! the public ones built in (webpki-roots), and the machine's own store as well, so a control plane behind a private
//! certificate authority (a company's, a home lab's, a staging cell's) can be linked to once its CA is trusted on the
//! machine. The machine's store follows the usual variables: `SSL_CERT_FILE` (a PEM file of any number of certificates)
//! or `SSL_CERT_DIR` (directories of them, `:`-separated) take its place when set, as in OpenSSL; otherwise it's the
//! system's own store (`/etc/ssl/certs` and the like on Linux, the keychain on macOS).
//!
//! A store that can't be read only loses its certificates (logged once): the built-in ones still work.

use std::sync::{Arc, OnceLock};

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;

/// The roots: the built-in public ones, then `extra` (the machine's), skipping any that don't parse. Answers how many of
/// `extra` were taken.
pub fn roots(extra: Vec<CertificateDer<'static>>) -> (RootCertStore, usize) {
    let mut store = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let (added, _ignored) = store.add_parsable_certificates(extra);
    (store, added)
}

fn machine_roots() -> Vec<CertificateDer<'static>> {
    let found = rustls_native_certs::load_native_certs();
    for e in &found.errors {
        tracing::warn!("the machine's certificate store (SSL_CERT_FILE, SSL_CERT_DIR or the system's): {e}");
    }
    found.certs
}

/// A client configuration trusting `store`, with the process's crypto provider (aws-lc-rs when none was installed).
pub fn client_config(store: RootCertStore) -> Arc<rustls::ClientConfig> {
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the default provider supports the default protocol versions")
        .with_root_certificates(store)
        .with_no_client_auth();
    Arc::new(config)
}

/// The connector for the link and its streams, built once (reading the machine's store is slow on some systems).
pub fn connector() -> tokio_tungstenite::Connector {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let config = CONFIG.get_or_init(|| {
        let (store, added) = roots(machine_roots());
        tracing::debug!(added, total = store.len(), "TLS roots for the control plane link: built-in and the machine's");
        client_config(store)
    });
    tokio_tungstenite::Connector::Rustls(config.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    /// A private CA and a certificate for `localhost` it signed, as a self-hoster's would be.
    fn private_ca() -> (CertificateDer<'static>, rustls::ServerConfig) {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.distinguished_name.push(rcgen::DnType::CommonName, "test private CA");
        let ca_cert = ca.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(ca, ca_key);
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap().signed_by(&leaf_key, &issuer).unwrap();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone(), ca_cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
            )
            .unwrap();
        (ca_cert.der().clone(), server)
    }

    /// A wss:// server on localhost behind the private CA, answering one message with "ok".
    async fn serve(server: rustls::ServerConfig) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else { return };
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tls).await else { return };
                    if ws.next().await.is_some() {
                        let _ = ws.send("ok".into()).await;
                    }
                });
            }
        });
        format!("wss://localhost:{port}/v1/link")
    }

    async fn dial(url: &str, store: RootCertStore) -> Result<String, String> {
        let req = url.into_client_request().unwrap();
        let connector = tokio_tungstenite::Connector::Rustls(client_config(store));
        let (mut ws, _) = tokio_tungstenite::connect_async_tls_with_config(req, None, false, Some(connector))
            .await
            .map_err(|e| e.to_string())?;
        ws.send("hi".into()).await.map_err(|e| e.to_string())?;
        Ok(ws.next().await.unwrap().unwrap().into_text().unwrap().to_string())
    }

    /// sc-10766: a control plane behind a private CA links once the machine trusts that CA, and not before; the
    /// built-in public roots stay in either way.
    #[tokio::test]
    async fn a_private_ca_the_machine_trusts_is_trusted_for_the_link() {
        crate::test_watchdog::watch();
        let (ca, server) = private_ca();
        let url = serve(server).await;
        let (public_only, none) = roots(vec![]);
        assert_eq!(none, 0);
        assert!(public_only.len() > 100, "the built-in roots are there");
        let refused = dial(&url, public_only).await.unwrap_err();
        assert!(refused.to_lowercase().contains("certificate"), "{refused}");
        let (with_ca, added) = roots(vec![ca, CertificateDer::from(b"not a certificate".to_vec())]);
        assert_eq!(added, 1, "the unparsable one is skipped, the CA taken");
        assert_eq!(dial(&url, with_ca).await.unwrap(), "ok");
    }

    /// The machine's store is read through the usual variables (rustls-native-certs): here, a PEM file named by
    /// `SSL_CERT_FILE`, in a child process so the variable doesn't leak into other tests.
    #[test]
    fn ssl_cert_file_names_the_machines_store() {
        if let Ok(path) = std::env::var("FLEETLAYER_TLS_TEST_CHILD") {
            let certs = machine_roots();
            assert_eq!(certs.len(), 1, "only the file's certificate, in place of the system's: {path}");
            return;
        }
        let (ca, _) = private_ca();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ca.pem");
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ca.as_ref());
        let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
        let pem = format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"));
        std::fs::write(&file, pem).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tls::tests::ssl_cert_file_names_the_machines_store", "--nocapture"])
            .env("FLEETLAYER_TLS_TEST_CHILD", &file)
            .env("SSL_CERT_FILE", &file)
            .env_remove("SSL_CERT_DIR")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
    }
}
