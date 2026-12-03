//! The real node binary, built with the whole workspace the way a release is, gets as far as a TLS handshake with
//! its control plane without panicking. On 3 Dec 2026 every shipped node panicked right there: two dependencies
//! turned on both of rustls's crypto providers, so rustls had no default, and the panic in the link's task left the
//! node running but never linked. Every other end-to-end test links over plain `ws://` and never builds a TLS config,
//! so they all passed. Here the "control plane" is a TCP port that hangs up on the handshake: the node must report
//! that as a failed link (and keep trying), not panic.
//!
//! The other programs come from the same build: `cargo build --workspace --bins` before the tests (CI does).

#![cfg(unix)]

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn the_node_reaches_a_tls_handshake_without_panicking() {
    let dir = common::bin_dir(&["fleetlayer-node"]);
    let home = tempfile::Builder::new().prefix("fltls").tempdir().unwrap();
    let h = home.path();

    // Takes each connection and closes it, so the node's TLS handshake fails at once.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            drop(c);
        }
    });

    std::fs::create_dir_all(h.join(".config/fleetlayer")).unwrap();
    std::fs::write(h.join(".config/fleetlayer/node-token"), "t".repeat(64)).unwrap();
    std::fs::write(
        h.join(".config/fleetlayer/node.yaml"),
        format!(
            "name: tls\nskills: false\ncontrol:\n  url: \"wss://127.0.0.1:{port}/v1/link\"\n  token_file: {}/.config/fleetlayer/node-token\nplugins: []\n",
            h.display()
        ),
    )
    .unwrap();

    // Its log goes to standard output, a panic's message to standard error: both into one file.
    let log = h.join("node.log");
    let out = std::fs::File::create(&log).unwrap();
    let mut node = Command::new(dir.join("fleetlayer-node"))
        .env("HOME", h)
        .env("FLEETLAYER_INSTANCE", "tls-link-test")
        .env("FLEETLAYER_LOG", "info")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("FLEETLAYER_CONFIG")
        .env_remove("FLEETLAYER_SOCKET")
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();

    let until = Instant::now() + Duration::from_secs(60);
    let text = loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("panicked") || text.contains("linking to the control plane:") || Instant::now() > until {
            break text;
        }
        if let Ok(Some(status)) = node.try_wait() {
            panic!("the node exited ({status}) before trying to link:\n{text}");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = node.kill();
    let _ = node.wait();

    assert!(!text.contains("panicked"), "the node panicked on its way to a TLS link:\n{text}");
    assert!(text.contains("linking to the control plane:"), "the node never reported its failed TLS link:\n{text}");
}
