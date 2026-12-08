//! Support access windows through the provisioner (`docs/cells.md`, "Support access windows"). The provisioner only
//! relays: the staff member's signed ask or close goes to the cell's plane, which checks the signatures, files the
//! owner's approval and answers the window. Nothing the provisioner or the support service holds can open a window or
//! act in one.
//!
//! What the provisioner keeps for each cell: a relay token (`support-relay`, which no pod mounts) and the plane's
//! support settings (`plane-settings`, `support.json`: its own settings below and the token's hash), which it writes again
//! whenever they differ, at each renewal pass and before each relayed request. The plane reads that file at each use.
//! A cell gets neither until support windows are turned on (`plane-settings` may hold the key log's witnesses before).

use axum::http::{Method, StatusCode};
use axum::response::Response;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, ListParams, Patch, PatchParams};
use kube::{Client, ResourceExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{self, namespace};
use crate::crd::Cell;
use crate::provision::{Server, answer, create_or_keep, random_bytes};
use crate::render::{API_PORT, PLANE_SETTINGS_SECRET, SUPPORT_RELAY_KEY, SUPPORT_RELAY_SECRET, SUPPORT_SETTINGS_KEY};

/// The provisioner's `support:` settings. Off unless `windows` is on.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub windows: bool,
    /// The support CA's public key (Ed25519, base64url) the planes are offered: each pins it only once one of its
    /// owners' devices approves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca: Option<String>,
    /// Revoked staff key fingerprints (`SHA256:…`): every plane refuses them from the next request on, and keeps
    /// refusing them after they come off this list.
    #[serde(default)]
    pub revoked: Vec<String>,
}

/// How many of a cell's windows the list shows, newest first.
const LIST_MAX: usize = 20;

impl Settings {
    pub fn is_off_and_empty(&self) -> bool {
        *self == Settings::default()
    }

    pub fn check(&self) -> anyhow::Result<()> {
        if let Some(ca) = &self.ca {
            fleetlayer_plane::public_from_b64(ca.trim()).map_err(|e| anyhow::anyhow!("provisioner.support.ca: {e}"))?;
        }
        for r in &self.revoked {
            anyhow::ensure!(
                fleetlayer_plane::support::normal_fingerprint(r).is_some(),
                "provisioner.support.revoked: {r:?} isn't a key fingerprint (SHA256: and 64 hex digits)"
            );
        }
        anyhow::ensure!(
            !self.windows || self.ca.is_some(),
            "provisioner.support.windows is on but there's no ca: no plane could believe an ask"
        );
        Ok(())
    }

    /// The plane's settings file for a relay token with this hash.
    pub fn file(&self, relay_token_hash: &str) -> String {
        serde_json::to_string(&json!({
            "windows": self.windows,
            "ca": self.ca.as_deref().map(str::trim),
            "revoked": self.revoked.iter().filter_map(|r| fleetlayer_plane::support::normal_fingerprint(r)).collect::<Vec<_>>(),
            "relay_token_hash": relay_token_hash,
        }))
        .expect("JSON")
    }
}

fn read_key(secret: &Secret, key: &str) -> Option<String> {
    secret.data.as_ref().and_then(|d| d.get(key)).map(|b| String::from_utf8_lossy(&b.0).trim().to_string())
}

/// Makes the cell's relay token if it has none, writes the plane's support settings if they differ from these, and
/// answers the token.
pub async fn sync(client: &Client, cell: &str, s: &Settings) -> anyhow::Result<String> {
    let secrets: Api<Secret> = Api::namespaced(client.clone(), &namespace(cell));
    if secrets.get_opt(SUPPORT_RELAY_SECRET).await?.is_none() {
        let token = format!("flr_{}", hex::encode(random_bytes(32)));
        let secret: Secret = serde_json::from_value(json!({
            "metadata": { "name": SUPPORT_RELAY_SECRET }, "stringData": { SUPPORT_RELAY_KEY: token }
        }))?;
        create_or_keep(&secrets, &secret).await?;
    }
    // Read back, so the plane gets the hash of the token that's really there.
    let token = read_key(&secrets.get(SUPPORT_RELAY_SECRET).await?, SUPPORT_RELAY_KEY)
        .filter(|t| t.starts_with("flr_"))
        .ok_or_else(|| anyhow::anyhow!("the cell's Secret {SUPPORT_RELAY_SECRET} holds no token"))?;
    put_plane_setting(&secrets, SUPPORT_SETTINGS_KEY, &s.file(&hex::encode(Sha256::digest(token.as_bytes())))).await?;
    Ok(token)
}

/// One of the cell's `plane-settings`, if it has that Secret and that key.
pub(crate) async fn plane_setting(secrets: &Api<Secret>, key: &str) -> anyhow::Result<Option<String>> {
    Ok(secrets.get_opt(PLANE_SETTINGS_SECRET).await?.and_then(|s| read_key(&s, key)))
}

/// Writes one of the cell's `plane-settings` if it differs from `want`, making the Secret if there's none. Only that
/// key is touched: the Secret holds the plane's other settings too.
pub(crate) async fn put_plane_setting(secrets: &Api<Secret>, key: &str, want: &str) -> anyhow::Result<()> {
    let current = match secrets.get_opt(PLANE_SETTINGS_SECRET).await? {
        Some(secret) => read_key(&secret, key),
        None => {
            let secret: Secret = serde_json::from_value(json!({
                "metadata": { "name": PLANE_SETTINGS_SECRET }, "stringData": { key: want }
            }))?;
            create_or_keep(secrets, &secret).await?;
            plane_setting(secrets, key).await?
        }
    };
    if current.as_deref() != Some(want) {
        secrets
            .patch(
                PLANE_SETTINGS_SECRET,
                &PatchParams::default(),
                &Patch::Merge(json!({ "stringData": { key: want } })),
            )
            .await?;
    }
    Ok(())
}

/// Keeps every cell's support settings in step with the provisioner's: at each renewal pass. A cell without them is
/// left alone while support windows are off. Returns how many it wrote or checked.
pub async fn sync_all(client: &Client, s: &Settings) -> anyhow::Result<usize> {
    let cells: Api<Cell> = Api::all(client.clone());
    let mut n = 0;
    let mut failed = vec![];
    for cell in cells.list(&ListParams::default()).await? {
        let name = cell.name_any();
        if crate::deletion::purging(&cell) {
            continue;
        }
        let result: anyhow::Result<bool> = async {
            if !s.windows {
                let secrets: Api<Secret> = Api::namespaced(client.clone(), &namespace(&name));
                if plane_setting(&secrets, SUPPORT_SETTINGS_KEY).await?.is_none() {
                    return Ok(false);
                }
            }
            sync(client, &name, s).await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(true) => n += 1,
            Ok(false) => {}
            Err(e) => failed.push(format!("{name}: {e:#}")),
        }
    }
    anyhow::ensure!(failed.is_empty(), "writing support settings failed for {}", failed.join("; "));
    Ok(n)
}

/// A window ID as the plane makes them: `sw_` and 26 base32 characters.
pub fn window_id_ok(id: &str) -> bool {
    id.strip_prefix("sw_")
        .is_some_and(|r| r.len() == 26 && r.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)))
}

fn plane_url(cell: &str, rest: &str) -> String {
    format!("http://control.{}.svc:{API_PORT}/v1/support/windows{rest}", namespace(cell))
}

/// `…/v1/cells/<name>/support-windows[/<id>[/close]]`: relays to the cell's plane with its relay token.
pub async fn relay(server: &Server, keyid: &str, method: &Method, name: &str, rest: &[&str], body: &[u8]) -> Response {
    let s = &server.settings.support;
    if !s.windows {
        return answer(StatusCode::NOT_FOUND, json!({ "error": "support windows are off" }));
    }
    if config::check_cell_name(name).is_err() {
        return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" }));
    }
    let cells: Api<Cell> = Api::all(server.client.clone());
    let cell = match cells.get_opt(name).await {
        Ok(Some(c)) => c,
        Ok(None) => return answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" })),
        Err(e) => {
            tracing::error!("reading cell {name}: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
        }
    };
    let state = crate::provision::state(&cell, &server.config, &server.settings.public);
    if state["state"] != "ready" {
        return answer(StatusCode::CONFLICT, json!({ "error": "the cell isn't running", "state": state["state"] }));
    }
    let plane_id = cell.status.as_ref().and_then(|st| st.plane_id.clone());
    let (method, url, ask) = match (method, rest) {
        (&Method::POST, []) => {
            if let Err(why) = check_ask(body, name, plane_id.as_deref()) {
                return answer(StatusCode::BAD_REQUEST, json!({ "error": why }));
            }
            (Method::POST, plane_url(name, ""), true)
        }
        (&Method::GET, []) => return list(server, name).await,
        (&Method::GET, [id]) if window_id_ok(id) => (Method::GET, plane_url(name, &format!("/{id}")), false),
        (&Method::POST, [id, "close"]) if window_id_ok(id) => {
            (Method::POST, plane_url(name, &format!("/{id}/close")), false)
        }
        (&Method::GET, [_]) | (&Method::POST, [_, "close"]) => {
            return answer(StatusCode::NOT_FOUND, json!({ "error": "no such window" }));
        }
        _ => return answer(StatusCode::NOT_FOUND, json!({ "error": "no such endpoint" })),
    };
    let token = match sync(&server.client, name, s).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("support settings for cell {name}: {e:#}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
        }
    };
    let (status, answer_body) = match forward(server, method, &url, &token, body).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("relaying to cell {name}'s plane: {e:#}");
            return answer(StatusCode::BAD_GATEWAY, json!({ "error": "the cell's plane didn't answer" }));
        }
    };
    // The list comes from here: every ask the plane took (202), and every one it answered with the window already
    // there (409), which finds a window this log missed.
    let id = match status.as_u16() {
        202 => answer_body["id"].as_str(),
        409 => answer_body["window"]["id"].as_str(),
        _ => None,
    };
    if ask && let Some(id) = id.filter(|i| window_id_ok(i)) {
        let entry = json!({ "event": "support-window", "keyid": keyid, "cell": name, "window": id,
            "status": status.as_u16() });
        if let Err(e) = server.log.append(entry) {
            tracing::error!("logging support window {id} for cell {name}: {e:#}");
        }
    }
    answer(status, answer_body)
}

/// The ask names this cell and its plane: the plane checks the signatures, and that it's for its own plane ID; this
/// keeps an ask for one cell from being relayed to another.
fn check_ask(body: &[u8], cell: &str, plane_id: Option<&str>) -> Result<(), String> {
    let asking: fleetlayer_plane::support::Asking =
        serde_json::from_slice(body).map_err(|e| format!("the body: {e}"))?;
    let ask = &asking.ask.payload;
    if ask["cell"].as_str() != Some(cell) {
        return Err("the ask is for another cell".into());
    }
    match plane_id {
        Some(p) if ask["plane_id"].as_str() == Some(p) => Ok(()),
        Some(_) => Err("the ask is for another plane".into()),
        None => Err("the cell's plane isn't set up yet".into()),
    }
}

async fn forward(
    server: &Server,
    method: Method,
    url: &str,
    token: &str,
    body: &[u8],
) -> anyhow::Result<(StatusCode, Value)> {
    let mut req =
        server.http.request(method.clone(), url).bearer_auth(token).timeout(std::time::Duration::from_secs(15));
    if method == Method::POST {
        req = req.header("content-type", "application/json").body(body.to_vec());
    }
    let resp = req.send().await?;
    let status = StatusCode::from_u16(resp.status().as_u16())?;
    let bytes = resp.bytes().await?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow::anyhow!("the plane answered {status} with a body that isn't JSON: {e}"))?;
    Ok((status, value))
}

/// The window IDs the log has for a cell, newest first, each once.
pub fn logged_windows(log: &str, cell: &str) -> Vec<String> {
    let mut ids: Vec<String> = vec![];
    for line in log.lines().rev() {
        let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
        if e["event"] != "support-window" || e["cell"].as_str() != Some(cell) {
            continue;
        }
        if let Some(id) = e["window"].as_str().filter(|i| window_id_ok(i))
            && !ids.iter().any(|i| i == id)
        {
            ids.push(id.to_string());
            if ids.len() == LIST_MAX {
                break;
            }
        }
    }
    ids
}

/// `GET …/support-windows`: the windows asked through this provisioner, newest first, each as the plane has it now.
async fn list(server: &Server, name: &str) -> Response {
    let text = match std::fs::read_to_string(&server.settings.log) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            tracing::error!("reading the provisioner's log: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the provisioner's log can't be read" }));
        }
    };
    let ids = logged_windows(&text, name);
    if ids.is_empty() {
        return answer(StatusCode::OK, json!({ "windows": [] }));
    }
    let token = match sync(&server.client, name, &server.settings.support).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("support settings for cell {name}: {e:#}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }));
        }
    };
    let mut windows = vec![];
    for id in ids {
        match forward(server, Method::GET, &plane_url(name, &format!("/{id}")), &token, &[]).await {
            Ok((StatusCode::OK, w)) => windows.push(w),
            // A window the plane no longer has (a plane restored from before it): left out.
            Ok((StatusCode::NOT_FOUND, _)) => {}
            Ok((status, body)) => return answer(status, body),
            Err(e) => {
                tracing::warn!("relaying to cell {name}'s plane: {e:#}");
                return answer(StatusCode::BAD_GATEWAY, json!({ "error": "the cell's plane didn't answer" }));
            }
        }
    }
    answer(StatusCode::OK, json!({ "windows": windows }))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use fleetlayer_plane::Key;
    use fleetlayer_plane::support::{self, Ask, Asking, Cert, Close, ClosedBy, Closing, State, Window};
    use serde_json::{Value, json};

    /// 2026-12-08T09:00:00Z, the examples' "now".
    const NOW: i64 = 1_796_720_400;
    const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";

    /// The examples' made-up keys: the support CA and a staff member's.
    fn keys() -> (Key, Key) {
        (Key::from_seed(&[1; 32]), Key::from_seed(&[2; 32]))
    }

    fn at(secs: i64) -> String {
        jiff::Timestamp::from_second(NOW + secs).unwrap().to_string()
    }

    fn asking() -> Asking {
        let (ca, staff) = keys();
        let cert = Cert {
            staff: "6f1c2d3e-5a4b-4c3d-8e2f-1a2b3c4d5e6f".into(),
            staff_name: "Sam Lee".into(),
            agent: false,
            key: fleetlayer_plane::public_b64(&staff.public()),
            issued_at: NOW - 86_400,
            not_after: NOW + 29 * 86_400,
        };
        let ask = Ask {
            plane_id: PLANE.into(),
            cell: "acme".into(),
            nonce: "q2Fz7Rk1Yb0cXv9WmLp3sA".into(),
            ticket: "sc-1234".into(),
            reason: "The owner asked why their second node won't link.".into(),
            minutes: 30,
            at: NOW,
        };
        Asking { certificate: support::certify(&ca, &cert), ask: support::sign_ask(&staff, &ask) }
    }

    fn closing() -> Closing {
        let (_, staff) = keys();
        let close = Close {
            plane_id: PLANE.into(),
            window: "sw_7h3k5m2p4qx5c6v7b2n4m6k3ja".into(),
            nonce: "Zx8Lr2Tn6Vb1Cq5Wd9Ky3H".into(),
            at: NOW + 600,
        };
        Closing { close: Some(support::sign_close(&staff, &close)) }
    }

    fn window(state: State) -> Window {
        let (_, staff) = keys();
        Window {
            id: "sw_7h3k5m2p4qx5c6v7b2n4m6k3ja".into(),
            state,
            decides: None,
            staff: "6f1c2d3e-5a4b-4c3d-8e2f-1a2b3c4d5e6f".into(),
            staff_name: "Sam Lee".into(),
            agent: false,
            key_fingerprint: support::fingerprint(&staff.public()),
            ticket: "sc-1234".into(),
            reason: "The owner asked why their second node won't link.".into(),
            minutes: 30,
            asked_at: at(0),
            decided_at: None,
            opened_at: None,
            ends_at: None,
            closed_at: None,
            closed_by: None,
        }
    }

    fn waiting(decides: &str) -> Window {
        Window { decides: Some(decides.into()), ..window(State::Waiting) }
    }

    fn open() -> Window {
        Window {
            decided_at: Some(at(120)),
            opened_at: Some(at(120)),
            ends_at: Some(at(120 + 30 * 60)),
            ..window(State::Open)
        }
    }

    fn closed(by: ClosedBy) -> Window {
        Window { state: State::Closed, closed_at: Some(at(600)), closed_by: Some(by), ..open() }
    }

    fn v<T: serde::Serialize>(t: &T) -> Value {
        serde_json::to_value(t).unwrap()
    }

    /// Each example: its file name, the request, the status and the body.
    fn examples() -> Vec<(&'static str, Value, u16, Value, Option<&'static str>)> {
        let base = "/v1/cells/acme/support-windows";
        let win = format!("{base}/sw_7h3k5m2p4qx5c6v7b2n4m6k3ja");
        let denied = Window {
            id: "sw_2b6d3f7h3jq4r5s6t7u2v3w4xa".into(),
            state: State::Denied,
            asked_at: at(-86_400),
            decided_at: Some(at(-86_400 + 300)),
            ..window(State::Denied)
        };
        let expired = Window {
            id: "sw_6c4e6g3k7mz2y3x4w5v6u7t2sa".into(),
            asked_at: at(-3 * 86_400),
            decided_at: Some(at(-3 * 86_400 + 60)),
            opened_at: Some(at(-3 * 86_400 + 60)),
            ends_at: Some(at(-3 * 86_400 + 60 + 1800)),
            ..window(State::Expired)
        };
        vec![
            (
                "support-window-ask",
                json!({ "method": "POST", "path": base, "body": v(&asking()) }),
                202,
                v(&waiting(support::DECIDES)),
                Some(
                    "Right after the ask: the plane has filed the owner's approval. ends_at counts from when an owner approves.",
                ),
            ),
            (
                "support-window-ask-no-device",
                json!({ "method": "POST", "path": base, "body": v(&asking()) }),
                202,
                v(&waiting(support::NOBODY_DECIDES)),
                Some(
                    "The plane has no owner with an approver device yet: show staff this; the window can't open until one is added.",
                ),
            ),
            (
                "support-window-get-open",
                json!({ "method": "GET", "path": win }),
                200,
                v(&open()),
                Some(
                    "An owner approved two minutes after the ask: open until ends_at, opened_at plus the minutes asked.",
                ),
            ),
            (
                "support-window-list",
                json!({ "method": "GET", "path": base }),
                200,
                json!({ "windows": [v(&closed(ClosedBy::Owner)), v(&denied), v(&expired)] }),
                Some("Newest first."),
            ),
            (
                "support-window-close",
                json!({ "method": "POST", "path": format!("{win}/close"), "body": v(&closing()) }),
                200,
                v(&closed(ClosedBy::Staff)),
                Some("Made with `fleetlayer support close --print` and relayed unchanged."),
            ),
            (
                "support-window-close-unsigned",
                json!({ "method": "POST", "path": format!("{win}/close"), "body": {} }),
                200,
                v(&closed(ClosedBy::Unsigned)),
                Some("A close without the staff member's signature still closes; the plane records it as unsigned."),
            ),
            (
                "error-support-window-busy",
                json!({ "method": "POST", "path": base, "body": v(&asking()) }),
                409,
                json!({ "error": "a window is already open or waiting for this cell", "window": v(&open()) }),
                Some("One window at a time: the one there now. A retried ask finds its own window here."),
            ),
            (
                "error-support-window-refused",
                json!({ "method": "POST", "path": base, "body": v(&asking()) }),
                400,
                json!({ "error": "the certificate has run out" }),
                Some("The plane's reason, as it gave it: a bad certificate, signature, ticket, reason or length."),
            ),
            (
                "error-support-windows-off",
                json!({ "method": "POST", "path": base, "body": v(&asking()) }),
                404,
                json!({ "error": "support windows are off" }),
                None,
            ),
            (
                "error-support-window-not-found",
                json!({ "method": "GET", "path": format!("{base}/sw_aaaaaaaaaaaaaaaaaaaaaaaaaa") }),
                404,
                json!({ "error": "no such window" }),
                None,
            ),
        ]
    }

    fn file(req: &Value, status: u16, body: &Value, note: Option<&str>) -> Value {
        let mut f = json!({ "request": req, "status": status });
        if let Some(n) = note {
            f["note"] = json!(n);
        }
        f["body"] = body.clone();
        f
    }

    #[test]
    fn the_support_window_examples_are_what_the_code_makes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("contract/provisioner");
        let mut wrong = vec![];
        for (name, req, status, body, note) in examples() {
            let path = dir.join(format!("{name}.json"));
            let want = file(&req, status, &body, note);
            let got: Option<Value> = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok());
            if got.as_ref() != Some(&want) {
                // The file it should be, between markers, so a changed example can be copied from the test's output.
                println!("=== {name}.json\n{}\n=== end", serde_json::to_string_pretty(&want).unwrap());
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "these examples aren't what the code makes (the output has each): {wrong:?}");
    }

    #[test]
    fn the_examples_signatures_check_out() {
        let (ca, staff) = keys();
        let a = asking();
        let (cert, key) = support::check_cert(&a.certificate, &ca.public(), NOW).unwrap();
        assert_eq!(key, staff.public());
        assert_eq!(cert.staff_name, "Sam Lee");
        assert_eq!(support::check_ask(&a.ask, &key, PLANE, NOW).unwrap().minutes, 30);
        let c = closing().close.unwrap();
        assert!(support::check_close(&c, &key, PLANE, "sw_7h3k5m2p4qx5c6v7b2n4m6k3ja", NOW + 600).is_ok());
    }

    #[test]
    fn the_relay_checks_the_ask_names_this_cell_and_its_plane() {
        let body = serde_json::to_vec(&asking()).unwrap();
        assert!(super::check_ask(&body, "acme", Some(PLANE)).is_ok());
        assert!(super::check_ask(&body, "other", Some(PLANE)).unwrap_err().contains("another cell"));
        assert!(super::check_ask(&body, "acme", Some("fp_zzzzzzzzzzzzzzzzzzzzzzzzzz")).unwrap_err().contains("plane"));
        assert!(super::check_ask(&body, "acme", None).is_err());
        assert!(super::check_ask(b"{}", "acme", Some(PLANE)).is_err());
    }

    #[test]
    fn window_ids_and_the_list_from_the_log() {
        assert!(super::window_id_ok("sw_7h3k5m2p4qx5c6v7b2n4m6k3ja"));
        for bad in
            ["sw_7h3k5m2p4qx5c6v7b2n4m6k3j", "sw_7h3k5m2p4qx5c6v7b2n4m6k3j1", "sw_7H3k5m2p4qx5c6v7b2n4m6k3ja", "../x"]
        {
            assert!(!super::window_id_ok(bad), "{bad}");
        }
        let line = |cell: &str, w: &str| json!({ "event": "support-window", "cell": cell, "window": w }).to_string();
        let log = [
            line("acme", "sw_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            json!({ "event": "create", "cell": "acme" }).to_string(),
            line("other", "sw_bbbbbbbbbbbbbbbbbbbbbbbbbb"),
            line("acme", "sw_cccccccccccccccccccccccccc"),
            line("acme", "sw_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            "not json".into(),
        ]
        .join("\n");
        assert_eq!(
            super::logged_windows(&log, "acme"),
            vec!["sw_aaaaaaaaaaaaaaaaaaaaaaaaaa", "sw_cccccccccccccccccccccccccc"],
            "newest first, each once, this cell's only"
        );
    }

    #[test]
    fn the_planes_settings_file_is_what_the_plane_reads() {
        let (ca, _) = keys();
        let fp = support::fingerprint(&Key::from_seed(&[9; 32]).public());
        let s = super::Settings {
            windows: true,
            ca: Some(fleetlayer_plane::public_b64(&ca.public())),
            revoked: vec![fp.replace(' ', "")],
        };
        s.check().unwrap();
        let file: Value = serde_json::from_str(&s.file(&"ab".repeat(32))).unwrap();
        assert_eq!(file["revoked"], json!([fp]), "written in the one form the plane compares");
        assert_eq!(file["relay_token_hash"], "ab".repeat(32));
        assert!(super::Settings { windows: true, ..Default::default() }.check().is_err(), "on with no CA");
        assert!(super::Settings { revoked: vec!["SHA256:12".into()], ..Default::default() }.check().is_err());
        assert!(super::Settings::default().check().is_ok(), "off by default");
    }
}
