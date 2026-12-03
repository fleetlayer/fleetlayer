//! The node's link to the control plane (tokio-tungstenite over rustls) builds its TLS config with rustls's
//! process-wide default provider. rustls picks one by itself only when exactly one of its `ring` and `aws-lc-rs`
//! features is on, and cargo turns features on for the whole workspace build. On 3 Dec 2026 the mail plugin's
//! lettre asked for `ring` while reqwest asked for `aws-lc-rs`: the node panicked on its first connect and stayed
//! unlinked. This fails while both are on (`scripts/on-dev test` builds the whole workspace, like the release).

#[test]
fn rustls_finds_its_default_provider() {
    let config = std::panic::catch_unwind(|| {
        rustls::ClientConfig::builder()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth()
    });
    assert!(
        config.is_ok(),
        "rustls has no default crypto provider: some dependency turns on both its `ring` and `aws-lc-rs` features"
    );
}
