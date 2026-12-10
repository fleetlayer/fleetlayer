//! `fleetlayer phone` on a computer reached through the relay: it waits for the control plane's tunnel and certificate
//! (its `/healthz`), then answers. It once built a second async runtime inside the CLI's own and panicked there, which
//! no test caught because `up` awaits the same wait. A fake control plane answers `/healthz` on a port of its own.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

#[test]
fn phone_through_the_relay_answers_without_panicking() {
    let home = std::env::temp_dir().join(format!("fl-phone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let config = home.join(".config/fleetlayer");
    let state = home.join(".local/state/fleetlayer/control");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("control.db"), b"").unwrap();
    std::fs::write(
        config.join("control.yaml"),
        "tls:\n  names: [k7m2qx4fpa.relay.test]\n  listen: 127.0.0.1:7602\n  relay: https://relay.test\n",
    )
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let pin = "A".repeat(43);
        let body = format!(r#"{{"ok":true,"relay":{{"connected":true}},"tls":{{"state":"ready","pin":"{pin}"}}}}"#);
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut buf = [0u8; 1024];
            let _ = conn.read(&mut buf);
            let _ = write!(conn, "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}");
        }
    });

    // --token stops at the relay's refusal before any database work, so the empty database is enough.
    let out = Command::new(env!("CARGO_BIN_EXE_fleetlayer"))
        .args(["phone", "--token", "--control-port", &port.to_string()])
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(stderr.contains("can't pair with this computer yet"), "{stderr}");
    assert_ne!(out.status.code(), Some(0), "{stderr}");
    let _ = std::fs::remove_dir_all(&home);
}
