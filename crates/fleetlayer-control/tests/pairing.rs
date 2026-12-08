//! Pairing a phone end to end (sc-11018): `device pair` makes a code next to a running control plane, the phone's
//! trade at `POST /v1/devices/pair` needs no token, and the device token it gets acts as the fleet's owner.

mod common;

use std::process::Command;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// One HTTP/1.0 request to the control plane: the status code and the body.
async fn http(api: &str, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(format!("127.0.0.1:{api}")).await.unwrap();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.0\r\nHost: localhost\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
}

#[tokio::test]
async fn a_code_from_the_command_line_pairs_a_phone_as_the_owner() {
    let (mut plane, _) = common::Plane::start("laptop");
    let db = plane.dir.path().join("control.db");
    let out = Command::new(common::BIN).arg("--db").arg(&db).args(["device", "pair", "--owner", "sam"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let code = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert!(code.starts_with("flp_"), "{code}");

    let body = format!(r#"{{"code":"{code}","label":"Sam's iPhone"}}"#);
    let (status, got) = http(&plane.api, "POST", "/v1/devices/pair", None, &body).await;
    assert_eq!(status, 200, "{got}");
    let got: serde_json::Value = serde_json::from_str(&got).unwrap();
    assert_eq!(got["handle"], "sam");
    let token = got["token"].as_str().unwrap();

    let (status, me) = http(&plane.api, "GET", "/v1/me", Some(token), "").await;
    assert_eq!(status, 200, "{me}");
    let me: serde_json::Value = serde_json::from_str(&me).unwrap();
    assert_eq!(me["person"]["handle"], "sam");
    assert_eq!(me["device"]["label"], "Sam's iPhone");

    let (status, _) = http(&plane.api, "POST", "/v1/devices/pair", None, &body).await;
    assert_eq!(status, 403, "a code works once");
    let _ = plane.child.kill();
}
