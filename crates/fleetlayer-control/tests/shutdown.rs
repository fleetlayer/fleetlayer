//! SIGTERM stops the control plane within a few seconds, and a linked node is told to reconnect (close code 1012)
//! instead of waiting for its link to time out.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

const BIN: &str = env!("CARGO_BIN_EXE_fleetlayer-control");

#[tokio::test]
async fn sigterm_closes_links_and_exits_quickly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.db");
    let out = Command::new(BIN).arg("--db").arg(&db).args(["node", "add", "laptop"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let token = String::from_utf8(out.stdout).unwrap().trim().to_string();

    // Any free ports, read back from its log: a port picked here first could be taken by another test's server
    // before this one binds it, and the link would reach that server instead.
    let mut child = Command::new(BIN)
        .arg("--db")
        .arg(&db)
        .args(["serve", "--listen", "127.0.0.1:0", "--hooks-listen", "127.0.0.1:0"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (log_tx, log) = std::sync::mpsc::channel::<String>();
    let stderr = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = log_tx.send(line);
        }
    });
    let wait_log = |what: &str| loop {
        let line = log.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("it never logged {what:?}"));
        if line.contains(what) {
            break line;
        }
    };
    let line = wait_log("fleetlayer-control listening");
    let api = line.split("listen=127.0.0.1:").nth(1).unwrap().split(' ').next().unwrap().to_string();

    // Link as the node, once the control plane listens.
    let started = Instant::now();
    let mut ws = loop {
        let mut req = format!("ws://127.0.0.1:{api}/v1/link").into_client_request().unwrap();
        req.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
        match tokio_tungstenite::connect_async(req).await {
            Ok((ws, _)) => break ws,
            Err(_) if started.elapsed() < Duration::from_secs(20) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => {
                let _ = child.kill();
                panic!("the control plane never accepted the link: {e}");
            }
        }
    };

    // The handshake can finish before the control plane has taken the link in; a link it doesn't hold yet gets no
    // close frame.
    wait_log("node linked");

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
