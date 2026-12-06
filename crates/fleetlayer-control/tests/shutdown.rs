//! SIGTERM stops the control plane within a few seconds, and a linked node is told to reconnect (close code 1012)
//! instead of waiting for its link to time out.

#![cfg(unix)]

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

#[tokio::test]
async fn sigterm_closes_links_and_exits_quickly() {
    let (mut plane, token) = common::Plane::start("laptop");
    let mut ws = plane.link(&token).await;
    // A link is the node's once its hello is welcomed (sc-10343). The handshake can finish before the control plane
    // has taken the link in; a link it doesn't hold yet gets no close frame.
    common::request(&mut ws, 1, "link/hello", common::hello(common::KEY)).await;
    plane.wait_log("node linked");
    let child = &mut plane.child;
    let dir = &plane.dir;

    let signalled = Instant::now();
    assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());

    let close = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(m) = ws.next().await {
            match m {
                Ok(Message::Close(frame)) => return frame,
                Ok(_) => continue,
                Err(e) => panic!("the link failed instead of closing: {e}"),
            }
        }
        None
    })
    .await
    .expect("a close frame within 5 s of SIGTERM");
    assert_eq!(close.map(|f| f.code), Some(CloseCode::Restart), "nodes are told the control plane is restarting");

    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if signalled.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            panic!("still running 8 s after SIGTERM");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(status.success(), "a clean exit, not killed: {status:?}");
    assert!(signalled.elapsed() < Duration::from_secs(5), "stopped in {:?}", signalled.elapsed());

    // The database is complete without its write-ahead log: SQLite checkpointed it on close.
    let wal = dir.path().join("control.db-wal");
    assert!(!wal.exists() || std::fs::metadata(&wal).unwrap().len() == 0, "the WAL was checkpointed");
}
