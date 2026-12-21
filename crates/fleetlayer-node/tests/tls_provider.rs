//! The node's link to the control plane (tokio-tungstenite over rustls) builds its TLS config with rustls's
//! process-wide default provider. rustls picks one by itself only when exactly one of its `ring` and `aws-lc-rs`
//! features is on, and cargo turns features on for the whole workspace build. On 3 Dec 2026 the mail plugin's
//! lettre asked for `ring` while reqwest asked for `aws-lc-rs`: the node panicked on its first connect and stayed
//! unlinked. This fails while both are on (`scripts/on-dev test` builds the whole workspace, like the release).

#[test]
#[allow(
    deprecated,
    reason = "builder() is the path under test: rustls choosing its own default provider, as the node's link does (deprecated in rustls 0.23.49)"
)]
fn rustls_finds_its_default_provider() {
    let config = std::panic::catch_unwind(|| {
        rustls::ClientConfig::builder().with_root_certificates(rustls::RootCertStore::empty()).with_no_client_auth()
    });
    assert!(
        config.is_ok(),
        "rustls has no default crypto provider: some dependency turns on both its `ring` and `aws-lc-rs` features"
    );
}

/// The node's TLS (its link to the control plane, and every client built on rustls's default provider) offers the
/// hybrid post-quantum key exchange first, so a recording of the traffic can't be opened by breaking X25519 alone
/// (sc-9054). rustls with aws-lc-rs offers X25519MLKEM768 by default; this fails if a dependency or a setting changes
/// that.
#[test]
#[allow(
    deprecated,
    reason = "builder() is the path under test: the default provider's key exchange order (deprecated in rustls 0.23.49)"
)]
fn tls_offers_the_post_quantum_key_exchange_first() {
    let config =
        rustls::ClientConfig::builder().with_root_certificates(rustls::RootCertStore::empty()).with_no_client_auth();
    let groups: Vec<rustls::NamedGroup> = config.crypto_provider().kx_groups.iter().map(|g| g.name()).collect();
    assert_eq!(groups.first(), Some(&rustls::NamedGroup::X25519MLKEM768), "offered first: {groups:?}");
    assert!(groups.contains(&rustls::NamedGroup::X25519), "X25519 alone stays for servers without it: {groups:?}");
}
