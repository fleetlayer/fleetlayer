## Linking machines to a control plane behind a private certificate authority

- **What it is:** a home lab, a company network or a staging setup that issues its own TLS certificates. A Rust
  client built with tokio-tungstenite's `rustls-tls-webpki-roots` feature trusts only the public roots compiled into
  it, so the node's `wss://` link failed with "invalid peer certificate: UnknownIssuer", even though curl and the
  browser on the same machine trusted the CA.
- **How it was solved:** the node builds its own rustls configuration: the built-in public roots, plus the machine's
  store through rustls-native-certs. That library reads `SSL_CERT_FILE` or `SSL_CERT_DIR` in place of the system store
  when either is set, as OpenSSL does. reqwest with rustls already used the platform verifier, so only the WebSocket
  had the gap.
- **Footguns:** either variable replaces the system store rather than adding to it, so point it at a bundle when
  you also need the system's private roots. The variable has to be set where the node runs (its systemd unit or
  launchd plist), not in your shell. The roots are read once, when the node starts: restart it after adding a CA.
- **Where it lives now:** `crates/fleetlayer-node/src/tls.rs`, and `docs/getting-started.md` (the control plane
  section). The guide: running a control plane on your own domain, private CA included.
