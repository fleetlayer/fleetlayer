//! How much memory the server holds for an unsigned upload near the size cap, measured as the test process's peak
//! resident memory (Linux): a binary of its own, so no other test's memory counts (sc-10017). Linux only, as a whole
//! file: elsewhere its helpers and imports would be unused, which clippy refuses.
#![cfg(target_os = "linux")]

use std::net::SocketAddr;

use fleetlayer_sync::model::api::{ChangeDocRequestV2, ErrorWrapper, Request};
use fleetlayer_sync::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use fleetlayer_sync_server::ServerState;
use fleetlayer_sync_server::config::{Config, DEFAULT_RETENTION, FeatureFlags};
use fleetlayer_sync_server::network::{DEFAULT_MAX_REQUEST, router};

mod common;

/// This process's resident memory now and at its peak, from /proc/self/status, in bytes.
fn rss() -> (usize, usize) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        let line = status.lines().find(|l| l.starts_with(name)).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<usize>()
            .unwrap()
            * 1024
    };
    (field("VmRSS:"), field("VmHWM:"))
}

const MIB: usize = 1024 * 1024;

/// Sends the `len` bytes in `file` to `route` over plain HTTP/1.1, a MiB at a time, and returns the answer's body.
async fn post_from_file(
    addr: SocketAddr, method: &str, route: &str, file: &std::path::Path, len: usize,
) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "{method} {route} HTTP/1.1\r\nHost: {addr}\r\n{WIRE_FORMAT_HEADER}: bincode\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut source = tokio::fs::File::open(file).await.unwrap();
    let mut piece = vec![0; MIB];
    loop {
        let n = source.read(&mut piece).await.unwrap();
        if n == 0 {
            break;
        }
        stream.write_all(&piece[..n]).await.unwrap();
    }
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let at = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    assert!(answer.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&answer[..at]));
    answer.split_off(at + 4)
}

#[tokio::test]
async fn an_unsigned_upload_near_the_cap_holds_no_more_than_its_body() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        features: FeatureFlags { new_accounts: true, meta_v2: true },
        data_cap: 1 << 30,
        retention: DEFAULT_RETENTION,
    };
    let state = ServerState::open(dir.path(), config).unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app =
        router(state, DEFAULT_MAX_REQUEST).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // a request signed properly by a key no account has: checked as far as it can be without decoding
    let body = common::packed_upload(common::Signer::Stranger, false);
    let sent = body.len();
    // from a file, a piece at a time, so the client holds none of it while the server's peak is measured
    let file = dir.path().join("upload");
    std::fs::write(&file, &body).unwrap();
    drop(body);
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let (before, _) = rss();
    let answer = post_from_file(
        addr,
        ChangeDocRequestV2::METHOD.as_str(),
        ChangeDocRequestV2::ROUTE,
        &file,
        sent,
    )
    .await;
    let answer: Result<(), ErrorWrapper<<ChangeDocRequestV2 as Request>::Error>> =
        WireFormat::Bincode.deserialize(&answer).unwrap();
    let held = rss().1.saturating_sub(before);
    eprintln!(
        "{answer:?}: a {} MiB unsigned upload made the server hold {} MiB more at its peak ({:.2}x the body)",
        sent / MIB,
        held / MIB,
        held as f64 / sent as f64
    );
    assert_eq!(answer, Err(ErrorWrapper::InvalidAuth));
    // the body itself, and little else: its signer is checked before any of it is decoded (915 MiB, 3.6 times the
    // body, when the server decoded first)
    assert!(held < sent * 3 / 2, "held {} MiB for a {} MiB body", held / MIB, sent / MIB);
}
