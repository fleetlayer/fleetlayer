//! A control plane started for a test, and links to it as a node.

#![allow(dead_code, reason = "each test file uses the part it needs")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures::SinkExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const BIN: &str = env!("CARGO_BIN_EXE_fleetlayer-control");

pub type Link = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub struct Plane {
    pub dir: tempfile::TempDir,
    pub child: Child,
    pub api: String,
    log: std::sync::mpsc::Receiver<String>,
}

impl Plane {
    /// A control plane with node `node` enrolled, serving on free ports: and the node's token.
    pub fn start(node: &str) -> (Plane, String) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("control.db");
        let out = Command::new(BIN).arg("--db").arg(&db).args(["node", "add", node]).output().unwrap();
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
        let mut plane = Plane { dir, child, api: String::new(), log };
        let line = plane.wait_log("fleetlayer-control listening");
        plane.api = line.split("listen=127.0.0.1:").nth(1).unwrap().split(' ').next().unwrap().to_string();
        (plane, token)
    }

    /// The next log line that contains `what`.
    pub fn wait_log(&self, what: &str) -> String {
        loop {
            let line =
                self.log.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("it never logged {what:?}"));
            if line.contains(what) {
                break line;
            }
        }
    }

    /// A link as the node holding `token`, once the control plane listens.
    pub async fn link(&mut self, token: &str) -> Link {
        let started = Instant::now();
        loop {
            let mut req = format!("ws://127.0.0.1:{}/v1/link", self.api).into_client_request().unwrap();
            req.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
            match tokio_tungstenite::connect_async(req).await {
                Ok((ws, _)) => break ws,
                Err(_) if started.elapsed() < Duration::from_secs(20) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => {
                    let _ = self.child.kill();
                    panic!("the control plane never accepted the link: {e}");
                }
            }
        }
    }
}

impl Drop for Plane {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// An age X25519 public key for a test node's hello.
pub const KEY: &str = "age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqsx6jc8m";

/// Send a JSON-RPC request on `ws`.
pub async fn request(ws: &mut Link, id: u64, method: &str, params: serde_json::Value) {
    let m = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    ws.send(Message::Text(m.to_string().into())).await.unwrap();
}

/// Send a JSON-RPC notification on `ws`.
pub async fn notify(ws: &mut Link, method: &str, params: serde_json::Value) {
    let m = serde_json::json!({"jsonrpc": "2.0", "method": method, "params": params});
    ws.send(Message::Text(m.to_string().into())).await.unwrap();
}

/// A node's hello presenting `public_key`.
pub fn hello(public_key: &str) -> serde_json::Value {
    serde_json::json!({"protocol": fleetlayer_protocol::PROTOCOL, "version": "0.0.0", "machine": "m", "user": "u",
        "publicKey": public_key, "pqPublicKey": "age1pq1x"})
}
